"""测量同一批请求同时等待上游响应头时的进程占用，不用吞吐猜在途数。

Python 3.11+；Linux 读 /proc，Windows 另需 psutil。两个程序均用相同参数构建：
  cargo build --release --locked --no-default-features --bin aproxy
  python scripts/bench/inflight.py BASE [CANDIDATE] -c 256 --rounds 6 > samples.jsonl
另跑 --stream 和 --delivery forward。每行一轮的原始值；失败立即停止，不丢弃该轮。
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
import time
from contextlib import contextmanager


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


@contextmanager
def instance(binary, upstream, delivery):
    # 每轮独立进程、独立 home；让系统选端口，从本轮登记记录取回，绝不探测或停止其他 home。
    with tempfile.TemporaryDirectory(prefix='apb-') as tmp:
        home = Path(tmp).resolve()
        env = {k: v for k, v in os.environ.items()
               if not k.lower().endswith('_proxy') and k not in ('RUST_LOG', 'APROXY_RUN_DIR')}
        env.update(APROXY_HOME=str(home), HOME=str(home), USERPROFILE=str(home), NO_PROXY='*')
        config = home / 'config.toml'
        config.write_text(f'listen_addr = "{HOST}:0"\nbase_url = "http://{HOST}:{upstream}"\n'
                          f'delivery = "{delivery}"\n', encoding='utf-8')
        with (home / 'console').open('wb') as log, subprocess.Popen(
            [binary, 'start', '--foreground', '--config', config, '--note', 'isolated benchmark'],
            env=env, stdout=log, stderr=subprocess.STDOUT,
        ) as child:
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
                        break
                    time.sleep(.01)
                if port is None:
                    raise RuntimeError((home / 'console').read_text(errors='replace')[-1024:])
                yield child.pid, port, home
                if child.poll() is not None:
                    raise RuntimeError(f'proxy exited before stop: {child.returncode}')
            finally:
                try:
                    if port and child.poll() is None:
                        subprocess.run([binary, 'stop', str(port)], env=env, timeout=15,
                                       check=True, stdout=subprocess.DEVNULL)
                        if child.wait(5) != 0:
                            raise RuntimeError(f'proxy exited {child.returncode}')
                finally:
                    # 只有启动没有完成或退出失败才需要兜底；句柄专属于刚才启动的前台子进程。
                    if child.poll() is None:
                        child.terminate()
                        child.wait(5)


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


async def measure(binary, count, stream, delivery):
    arrived, release = asyncio.Event(), asyncio.Event()
    seen = set()
    kind = 'text/event-stream' if stream else 'application/json'

    # 双向正文均为 1 KiB，每个连接有独立标识，错配也判失败。只切换 Accept 与响应类型。
    def payload(i, response):
        start = b'data: ' if stream and response else b''
        start += b'{"id":%d,"padding":"' % i
        end = b'"}\n\n' if stream and response else b'"}'
        return start.ljust(1024 - len(end), b'x' if response else b'a') + end

    async def mock(reader, writer):
        try:
            line, body = await message(reader)
            i = int(line.split()[1].split(b'/')[-1])
            if (line != f'POST /bench/{i} HTTP/1.1\r\n'.encode() or not 0 <= i < count
                    or i in seen or body != payload(i, False)):
                raise ValueError(f'wrong or repeated request {i}')
            seen.add(i)
            if len(seen) == count:
                arrived.set()
            await release.wait()
            writer.write(f'HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: 1024\r\n'
                         'Connection: close\r\n\r\n'.encode() + payload(i, True))
            await writer.drain()
        finally:
            writer.close()

    async def client(i, port):
        reader, writer = await asyncio.open_connection(HOST, port)
        try:
            writer.write(f'POST /bench/{i} HTTP/1.1\r\nHost: {HOST}:{port}\r\nAccept: {kind}\r\n'
                         'Content-Type: application/json\r\nContent-Length: 1024\r\n'
                         'Connection: close\r\n\r\n'.encode() + payload(i, False))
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
            # 所有请求都到达模拟上游之后才拍照；不要把正在上传或已经完成的算作等待者。
            async with asyncio.timeout(12), asyncio.TaskGroup() as tasks:
                await server.start_serving()
                for i in range(count):
                    tasks.create_task(client(i, port))
                await arrived.wait()
                await asyncio.sleep(.15)
                held = snapshot(pid)
                release.set()
            server.close()
            await asyncio.sleep(.25)
            settled = snapshot(pid)
            if any(home.rglob('*.spooltmp')):
                raise RuntimeError('leftover spool file')
            return dict(idle=idle, held=held, settled=settled, verified=len(seen))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base', type=Path)
    parser.add_argument('candidate', type=Path, nargs='?')
    parser.add_argument('-c', '--concurrency', type=int, default=128)
    parser.add_argument('--rounds', type=int, default=6)
    parser.add_argument('--stream', action='store_true')
    parser.add_argument('--delivery', choices=['retry', 'forward'], default='retry')
    args = parser.parse_args()
    if args.rounds < 1 or args.concurrency < 1:
        parser.error('rounds and concurrency must be positive')
    if sys.platform not in ('linux', 'win32'):
        parser.error('requires Linux /proc or Windows psutil')
    arms = [('base', args.base)]
    if args.candidate:
        arms.append(('candidate', args.candidate))
    digests = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in arms}
    for n in range(args.rounds):
        for name, path in arms:
            row = dict(arm=name, sha256=digests[name], pair=n+1, os=platform.platform(),
                       delivery=args.delivery, stream=args.stream, count=args.concurrency)
            try:
                row.update(asyncio.run(measure(path.resolve(), args.concurrency, args.stream, args.delivery)))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
