"""测量同一批请求同时等待上游响应头时的进程占用，不用吞吐猜在途数。

Python 3.11+；Linux 读 /proc，Windows 另需 psutil。两个程序均用相同参数构建：
  cargo build --release --locked --no-default-features --bin aproxy
  python scripts/bench/inflight.py BASE [CANDIDATE] -c 256 --rounds 6 > samples.jsonl
另跑 --stream 和 --delivery forward。--upload-prefix N 改发 1 MiB 请求，在 100 Continue 后
只发前 N 字节再拍一次照（N 可为 0），随后仍完整上传。--response-prefix N 在模拟上游发出
响应头与 N 字节后暂停，区分等头和收体时的开销。每行一轮；失败立即停止，不丢弃该轮。
"""

import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager, ExitStack


HOST = "127.0.0.1"


def snapshot(pid):
    if sys.platform == "linux":
        proc = Path(f"/proc/{pid}")
        # PSS 按共享份额分摊映射。另存私有驻留和匿名内存，不与 Windows 私有提交量混用。
        kb = {line.split(':')[0]: int(line.split()[1])
              for line in (proc / 'smaps_rollup').read_text().splitlines() if line.endswith(' kB')}
        return dict(pss=kb['Pss'] * 1024, anonymous=kb['Anonymous'] * 1024,
                    private_resident=(kb['Private_Clean'] + kb['Private_Dirty']) * 1024,
                    fds=len(list((proc / 'fd').iterdir())), threads=len(list((proc / 'task').iterdir())))
    import psutil
    p = psutil.Process(pid)
    return dict(private_commit=p.memory_info().private, handles=p.num_handles(), threads=p.num_threads())


def watchdog_pid(home):
    # 前台实例的自检也会补种看护者。只看自己这一轮的登记记录；取样前核对启动参数。
    record = home / 'run' / 'watchdog.json'
    if not record.exists():
        return None
    pid = json.loads(record.read_bytes())['pid']
    if sys.platform == 'linux':
        args = Path(f'/proc/{pid}/cmdline').read_bytes().rstrip(b'\0').split(b'\0')
        args = [os.fsdecode(arg) for arg in args]
    else:
        import psutil
        args = psutil.Process(pid).cmdline()
    if args[1:] != ['__watchdog', '--home', str(home)]:
        raise RuntimeError('unexpected watchdog identity')
    return pid


def isolated_env(home):
    env = {k: v for k, v in os.environ.items()
           if not k.lower().endswith('_proxy') and k not in ('RUST_LOG', 'APROXY_RUN_DIR')}
    env.update(APROXY_HOME=str(home), HOME=str(home), USERPROFILE=str(home), NO_PROXY='*')
    return env


@contextmanager
def instance(binary, upstream, delivery, *, timing=None, format_config=''):
    # 每轮独立进程、独立 home；让系统选端口，从本轮登记记录取回，绝不探测或停止其他 home。
    with tempfile.TemporaryDirectory(prefix='apb-') as tmp:
        home = Path(tmp).resolve()
        env = isolated_env(home)
        config = home / 'config.toml'
        config.write_text(f'listen_addr = "{HOST}:0"\nbase_url = "http://{HOST}:{upstream}"\n'
                          f'delivery = "{delivery}"\n{format_config}', encoding='utf-8')
        with ExitStack() as stack:
            log = stack.enter_context((home / 'console').open('wb'))
            # 测启动时从创建进程前起算，不含临时目录、配置和日志文件的准备。
            if timing is not None:
                timing['start'] = time.perf_counter()
            child = stack.enter_context(subprocess.Popen(
                [binary, 'start', '--foreground', '--config', config, '--note', 'isolated benchmark'],
                env=env, stdout=log, stderr=subprocess.STDOUT,
            ))
            port = None
            try:
                deadline = time.monotonic() + 10
                while child.poll() is None and time.monotonic() < deadline:
                    record = next((home / 'run').glob('*.instance.json'), None)
                    if record:
                        info = json.loads(record.read_bytes())
                        if info['pid'] != child.pid or info['listen_addr'] != f'{HOST}:{record.name.split(".")[0]}':
                            raise RuntimeError('unexpected instance identity')
                        port = int(info['listen_addr'].split(':')[1])
                        if timing is not None:
                            timing['registry'] = time.perf_counter() - timing['start']
                        break
                    time.sleep(.0005 if timing is not None else .01)
                if port is None:
                    raise RuntimeError((home / 'console').read_text(errors='replace')[-1024:])
                yield child.pid, port, home
                if child.poll() is not None:
                    raise RuntimeError(f'proxy exited before stop: {child.returncode}')
            finally:
                try:
                    if port and child.poll() is None:
                        if timing is not None:
                            # 不能等 stop 命令返回才查进程：那样会把客户端确认退出的延迟算成服务排空。
                            # 另一个线程阻塞等本轮前台进程，不轮询控制端点，也不干扰它的关闭顺序。
                            def observe_exit():
                                child.wait()
                                timing['exit_at'] = time.perf_counter()

                            observer = threading.Thread(target=observe_exit)
                            observer.start()
                            stopping = time.perf_counter()
                        # 计时用管道的 EOF 等待 stop 命令，避免 Unix 上 wait(timeout) 的轮询退避。
                        subprocess.run([binary, 'stop', str(port)], env=env, timeout=15,
                                       check=True, stdout=subprocess.PIPE if timing is not None else subprocess.DEVNULL)
                        if timing is not None:
                            timing['stop_cli'] = time.perf_counter() - stopping
                            observer.join(5)
                            if observer.is_alive():
                                raise TimeoutError('foreground process still running after stop')
                            timing['server_exit'] = timing.pop('exit_at') - stopping
                            timing['stop'] = max(timing['stop_cli'], timing['server_exit'])
                        if child.wait(5) != 0:
                            raise RuntimeError(f'proxy exited {child.returncode}')
                finally:
                    # 只有启动没有完成或退出失败才需要兜底；句柄专属于刚才启动的前台子进程。
                    if child.poll() is None:
                        child.terminate()
                        child.wait(5)
                    # 看护者的工作目录就是 home，在 Windows 上不能趁它存活时删。只有测量结束、
                    # 实例已退出才缩短本轮看护者的空闲期；不改测量期间的默认设置，也不按 PID 杀进程。
                    if pid := watchdog_pid(home):
                        if sys.platform == 'win32':
                            import psutil
                            guard = psutil.Process(pid)
                        with (home / 'settings.json').open('x', encoding='utf-8') as settings:
                            json.dump({'watchdog': {'idle_exit_secs': 1}}, settings)
                        deadline = time.monotonic() + 75  # 下一轮 30 秒扫描确认空闲，再下一轮退出
                        while (home / 'run' / 'watchdog.json').exists():
                            if time.monotonic() >= deadline:
                                raise TimeoutError('watchdog did not retire')
                            time.sleep(.1)
                        if sys.platform == 'win32':
                            guard.wait(5)


async def message(reader):
    # 两个方向都可能有 chunked 帧，特别是 forward 的上行与保活的下行。
    first = await reader.readline()
    headers = {}
    while (line := await reader.readline()) != b'\r\n':
        key, value = line.split(b':', 1)
        headers[key.lower()] = value.strip()
    if headers.get(b'transfer-encoding') != b'chunked':
        return first, await reader.readexactly(int(headers[b'content-length']))
    body = bytearray()
    while length := int(await reader.readline(), 16):
        body.extend(await reader.readexactly(length))
        if await reader.readexactly(2) != b'\r\n':
            raise ValueError('bad chunk boundary')
    if await reader.readline() != b'\r\n':
        raise ValueError('bad chunk ending')
    return first, body


async def measure(binary, count, stream, delivery, upload_prefix, response_prefix):
    arrived, release = asyncio.Event(), asyncio.Event()
    uploading, proceed = asyncio.Event(), asyncio.Event()
    partial, finish = asyncio.Event(), asyncio.Event()
    ready = paused = 0
    size = 1024 if upload_prefix is None else 1024 * 1024
    seen = set()
    kind = 'text/event-stream' if stream else 'application/json'

    # 每个连接有独立标识，错配也判失败。响应恒为 1 KiB，避免放大上行时同时改变下行。
    def payload(i, response):
        start = b'data: ' if stream and response else b''
        start += b'{"id":%d,"padding":"' % i
        end = b'"}\n\n' if stream and response else b'"}'
        return start.ljust((1024 if response else size) - len(end), b'x' if response else b'a') + end

    async def mock(reader, writer):
        nonlocal paused
        try:
            line, body = await message(reader)
            i = int(line.split()[1].split(b'/')[-1])
            if (line != f'POST /bench/{i} HTTP/1.1\r\n'.encode() or not 0 <= i < count
                    or i in seen or body != payload(i, False)):
                raise ValueError(f'wrong or repeated request {i}')
            del body
            seen.add(i)
            if len(seen) == count:
                arrived.set()
            await release.wait()
            head = (f'HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: 1024\r\n'
                    'Connection: close\r\n\r\n').encode()
            data = payload(i, True)
            if response_prefix is None:
                writer.write(head + data)
            else:
                writer.write(head + data[:response_prefix])
                await writer.drain()
                paused += 1
                if paused == count:
                    partial.set()
                await finish.wait()
                writer.write(data[response_prefix:])
            await writer.drain()
        finally:
            writer.close()

    async def client(i, port):
        nonlocal ready
        reader, writer = await asyncio.open_connection(HOST, port)
        try:
            head = (f'POST /bench/{i} HTTP/1.1\r\nHost: {HOST}:{port}\r\nAccept: {kind}\r\n'
                    f'Content-Type: application/json\r\nContent-Length: {size}\r\n'
                    'Connection: close\r\n').encode()
            if upload_prefix is None:
                writer.write(head + b'\r\n' + payload(i, False))
            else:
                # 不靠 sleep 猜测请求是否已受理。收到 100 才算代理开始读体，这时暂停发送。
                writer.write(head + b'Expect: 100-continue\r\n\r\n')
                await writer.drain()
                if (await reader.readuntil(b'\r\n\r\n')).split()[1] != b'100':
                    raise ValueError(f'expected continue for request {i}')
                if upload_prefix:
                    writer.write(payload(i, False)[:upload_prefix])
                    await writer.drain()
                ready += 1
                if ready == count:
                    uploading.set()
                await proceed.wait()
                writer.write(payload(i, False)[upload_prefix:])
            await writer.drain()
            line, body = await message(reader)
            if line.split()[1] != b'200' or body != payload(i, True) or await reader.read(1):
                raise ValueError(f'wrong response {i}')
        finally:
            writer.close()

    # 先绑定端口，等 TaskGroup 就位再开始接收；模拟上游的异常也必须让整轮失败。
    def accept(reader, writer):
        tasks.create_task(mock(reader, writer))

    async with await asyncio.start_server(accept, HOST, 0, backlog=count, start_serving=False) as server:
        upstream = server.sockets[0].getsockname()[1]
        with instance(binary, upstream, delivery) as (pid, port, home):
            await asyncio.sleep(.15)
            idle = snapshot(pid)
            extra = {}
            # 所有请求都到达模拟上游之后才拍照；不要把正在上传或已经完成的算作等待者。
            async with asyncio.timeout(12), asyncio.TaskGroup() as tasks:
                await server.start_serving()
                for i in range(count):
                    tasks.create_task(client(i, port))
                if upload_prefix is not None:
                    await uploading.wait()
                    await asyncio.sleep(.15)
                    extra['uploading'] = snapshot(pid)
                    proceed.set()
                await arrived.wait()
                await asyncio.sleep(.15)
                held = snapshot(pid)
                release.set()
                if response_prefix is not None:
                    # drain 只证明已交给传输层，不能认为代理已经处理了这些字节。
                    # 两次采样都留下，便于辨别仍在读头/读体的过渡期与稳定占用。
                    await partial.wait()
                    await asyncio.sleep(.15)
                    extra['receiving_early'] = snapshot(pid)
                    await asyncio.sleep(.25)
                    extra['receiving'] = snapshot(pid)
                    finish.set()
            server.close()
            await asyncio.sleep(.25)
            settled = snapshot(pid)
            if any(home.rglob('*.spooltmp')):
                raise RuntimeError('leftover spool file')
            return dict(idle=idle, held=held, settled=settled, verified=len(seen), **extra)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base', type=Path)
    parser.add_argument('candidate', type=Path, nargs='?')
    parser.add_argument('-c', '--concurrency', type=int, default=128)
    parser.add_argument('--rounds', type=int, default=6)
    parser.add_argument('--stream', action='store_true')
    parser.add_argument('--upload-prefix', type=int)
    parser.add_argument('--response-prefix', type=int)
    parser.add_argument('--delivery', choices=['retry', 'forward'], default='retry')
    args = parser.parse_args()
    if args.rounds < 1 or args.concurrency < 1:
        parser.error('rounds and concurrency must be positive')
    if args.upload_prefix is not None and not 0 <= args.upload_prefix < 1024 * 1024:
        parser.error('upload prefix must be in [0, 1 MiB)')
    if args.response_prefix is not None and not 0 <= args.response_prefix < 1024:
        parser.error('response prefix must be in [0, 1 KiB)')
    if sys.platform not in ('linux', 'win32'):
        parser.error('requires Linux /proc or Windows psutil')
    arms = [('base', args.base)]
    if args.candidate:
        arms.append(('candidate', args.candidate))
    digests = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in arms}
    for n in range(args.rounds):
        for name, path in arms:
            row = dict(arm=name, sha256=digests[name], pair=n+1, os=platform.platform(),
                       delivery=args.delivery, stream=args.stream, count=args.concurrency,
                       upload_prefix=args.upload_prefix, response_prefix=args.response_prefix)
            try:
                row.update(asyncio.run(measure(path.resolve(), args.concurrency, args.stream,
                                               args.delivery, args.upload_prefix, args.response_prefix)))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
