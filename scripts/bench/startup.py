"""新进程启动和命令的端到端耗时。Python 3.11+，Windows 另需 psutil。

python startup.py BASE [CANDIDATE] --rounds 30 [--cold] > startup.jsonl
默认每轮先读完整个可执行文件。Linux --cold 只驱逐私有副本的文件页，分别在 --version
和前台启动前核对；不清系统缓存，不代表系统刚开机。status 和 stop 始终是热命令。
登记时间是轮询观测值；能服务以第一条回环请求双向核对成功为准，不重试探测。
从发起 stop 分别测到命令返回、前台进程退出，二者都完成才算本轮停止。
"""

import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile
from time import perf_counter

from inflight import HOST, instance, isolated_env, message, snapshot


def evict_copy(path):
    # fadvise 只是建议。文件映射本身不触页；用 mincore 查每页的驻留位，不能把未生效
    # 的建议当作冷启动。只操作本轮临时目录下属于测试用户的副本。
    import ctypes as c
    import mmap
    libc = c.CDLL(None, use_errno=True)
    with path.open('rb') as f:
        os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        with mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_COPY) as image:
            pages = (len(image) + mmap.PAGESIZE - 1) // mmap.PAGESIZE
            vec = (c.c_ubyte * pages)()
            addr = c.addressof(c.c_char.from_buffer(image))
            if libc.mincore(c.c_void_p(addr), c.c_size_t(len(image)), vec):
                raise OSError(c.get_errno(), 'mincore')
            if resident := sum(v & 1 for v in vec):
                raise RuntimeError(f'{resident}/{pages} executable pages still resident')
            return pages


async def measure(binary, row):
    timing = row['startup'] = {}
    with tempfile.TemporaryDirectory(prefix='apv-') as tmp:
        home = Path(tmp).resolve()
        env = isolated_env(home)
        if row['cold']:
            row['version_evicted_pages'] = evict_copy(binary)
        start = perf_counter()
        version = subprocess.run([binary, '--version'], env=env, capture_output=True,
                                 check=True, timeout=10)
        timing['version'] = perf_counter() - start
        if (version.stderr or any(home.iterdir()) or not re.fullmatch(
                rb'aproxy v\S+ \((desktop|headless); [^\r\n]+\)\r?\n', version.stdout)):
            raise ValueError('unexpected version output or home side effect')
        row['version'] = version.stdout.decode().strip()

    payload = b'{"probe":"' + b'x' * 1012 + b'"}'
    seen = 0

    async def mock(reader, writer):
        nonlocal seen
        try:
            line, body = await message(reader)
            if seen or line != b'POST /ready HTTP/1.1\r\n' or body != payload:
                raise ValueError('wrong or repeated upstream request')
            seen += 1
            writer.write(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n'
                         b'Content-Length: 1024\r\nConnection: close\r\n\r\n' + payload)
            await writer.drain()
        finally:
            writer.close()

    def accept(reader, writer):
        tasks.create_task(mock(reader, writer))

    async with await asyncio.start_server(accept, HOST, 0, start_serving=False) as server:
        if row['cold']:
            row['foreground_evicted_pages'] = evict_copy(binary)
        with instance(binary, server.sockets[0].getsockname()[1], 'retry', timing=timing) as proxy:
            pid, port, home = proxy
            async with asyncio.timeout(10), asyncio.TaskGroup() as tasks:
                await server.start_serving()
                reader, writer = await asyncio.open_connection(HOST, port)
                try:
                    writer.write(f'POST /ready HTTP/1.1\r\nHost: {HOST}:{port}\r\n'.encode() +
                                 b'Content-Type: application/json\r\nContent-Length: 1024\r\n'
                                 b'Connection: close\r\n\r\n' + payload)
                    await writer.drain()
                    line, body = await message(reader)
                    if line.split()[1] != b'200' or body != payload or await reader.read(1):
                        raise ValueError('wrong first response')
                    timing['first'] = perf_counter() - timing.pop('start')
                finally:
                    writer.close()
            server.close()
            if seen != 1:
                raise ValueError('expected one upstream request')
            row.update(verified=seen, after_first=snapshot(pid))
            if sys.platform == 'linux':
                io = Path(f'/proc/{pid}/io').read_text().splitlines()
                row['read_bytes'] = next(int(s.split()[1]) for s in io if s.startswith('read_bytes:'))
            # 必须是本轮实例在服务，不能把 CLI 成功输出空列表或过期登记当成成功查询。
            env = isolated_env(home)
            start = perf_counter()
            status = subprocess.run([binary, 'status', '--json'], env=env, capture_output=True,
                                    check=True, timeout=10)
            timing['status'] = perf_counter() - start
            doc = json.loads(status.stdout)
            live, = doc['instances']
            if (doc['unreadable'] or live['port'] != port or live['instance']['pid'] != pid
                    or live['liveness'] != 'live' or live['status']['state'] != 'serving'):
                raise ValueError('unexpected status identity or state')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path, nargs='?')
    p.add_argument('--cold', action='store_true')
    p.add_argument('--rounds', type=int, default=30)
    args = p.parse_args()
    if args.rounds < 1 or (args.cold and sys.platform != 'linux'):
        p.error('positive rounds required; --cold is Linux only')
    arms = [('base', args.base.resolve())]
    if args.candidate:
        arms.append(('candidate', args.candidate.resolve()))
    hashes = {key: hashlib.sha256(path.read_bytes()).hexdigest() for key, path in arms}
    with tempfile.TemporaryDirectory(prefix='apc-') as tmp:
        if args.cold:
            for i, (key, path) in enumerate(arms):
                copy = Path(tmp).resolve() / key
                with copy.open('xb') as f:
                    f.write(path.read_bytes())
                    f.flush()
                    os.fsync(f.fileno())
                copy.chmod(0o700)
                arms[i] = key, copy
        for pair in range(1, args.rounds + 1):
            for name, binary in arms:
                row = dict(arm=name, pair=pair, os=platform.platform(), count=1, delivery='retry',
                           cold=args.cold, sha256=hashes[name])
                try:
                    if hashlib.sha256(binary.read_bytes()).hexdigest() != hashes[name]:
                        raise ValueError('binary changed during measurement')
                    asyncio.run(measure(binary, row))
                except Exception as e:
                    print(json.dumps(row | {'failure': repr(e)}), flush=True)
                    raise
                print(json.dumps(row), flush=True)
            arms.reverse()


if __name__ == '__main__':
    main()
