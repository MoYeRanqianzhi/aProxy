"""回环 HTTP/1.1 连接复用与退潮：python connections.py BASE [CANDIDATE] -c 512 --rounds 6

每轮在一个实例里发两批同样大小的突发请求，再发一小批。下游每次新建连接，上游允许复用，
每批收齐所有请求才响应。--cooldown 185 另观察最后一批结束后两个 90 秒空闲周期的归还情况。
长间隔测试请给每一臂留出完整的观察窗口；计时含本机测试端调度，不代替持续吞吐测试。
"""

import argparse
import asyncio
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import platform
from time import perf_counter

from inflight import HOST, instance, message, snapshot


async def measure(binary, count, cooldown, row):
    accepted = 0
    live = set()

    def payload(wave, i):
        return (b'{"wave":%d,"id":%d,"padding":"' % (wave, i)).ljust(1022, b'a') + b'"}'

    async def mock(reader, writer, connection):
        try:
            # 上一份正文已按长度读完，下一次读到 EOF 才算连接归还；不靠总 FD 数猜复用。
            while first := await reader.read(1):
                line, body = await message(reader)
                i = int(line.split()[1].split(b'/')[-1])
                if (first + line != f'POST /bench/{wave}/{i} HTTP/1.1\r\n'.encode()
                        or not 0 <= i < size or i in seen or body != payload(wave, i)):
                    raise ValueError(f'wrong or duplicate upload {wave}/{i}')
                seen[i] = connection
                if len(seen) == size:
                    arrived.set()
                await release.wait()
                writer.write(b'HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n'
                             b'Content-Type: application/json\r\n\r\n' + body)
                await writer.drain()
                if not binary:  # 直连时遵守压测端的 Connection: close。
                    break
        finally:
            live.remove(connection)
            writer.close()

    def accept(reader, writer):
        nonlocal accepted
        accepted += 1
        live.add(accepted)
        tasks.create_task(mock(reader, writer, accepted))

    async def client(i):
        reader, writer = await asyncio.open_connection(HOST, port)
        try:
            body = payload(wave, i)
            writer.write(f'POST /bench/{wave}/{i} HTTP/1.1\r\nHost: {HOST}:{port}\r\n'
                         'Content-Type: application/json\r\nContent-Length: 1024\r\n'
                         'Connection: close\r\n\r\n'.encode() + body)
            await writer.drain()
            line, reply = await message(reader)
            if line.split()[1] != b'200' or reply != body or await reader.read(1):
                raise ValueError(f'wrong response {wave}/{i}')
        finally:
            writer.close()

    def sample():
        return dict(upstream_open=len(live), accepted=accepted, tools=snapshot(os.getpid()),
                    proxy=snapshot(proxy[0]) if proxy else None)

    async with asyncio.TaskGroup() as tasks, await asyncio.start_server(accept, HOST, 0, backlog=count) as server:
        upstream = server.sockets[0].getsockname()[1]
        with instance(binary, upstream, 'retry') if binary else nullcontext() as proxy:
            port = proxy[1] if proxy else upstream
            await asyncio.sleep(.15)
            row.update(idle=sample(), waves=[], cooldown=[])
            for wave, size in enumerate((count, count, min(count, 4))):
                seen = {}
                arrived, release = asyncio.Event(), asyncio.Event()
                previous = accepted
                start = perf_counter()
                async with asyncio.timeout(30), asyncio.TaskGroup() as clients:
                    for i in range(size):
                        clients.create_task(client(i))
                    await arrived.wait()
                    elapsed = perf_counter() - start
                    if len(set(seen.values())) != size:
                        raise ValueError('not all requests held simultaneously')
                    held = sample()
                    release.set()
                end = perf_counter()
                await asyncio.sleep(.25)
                row['waves'].append(dict(verified=len(seen), held=held, settled=sample(),
                                         reused=sum(c <= previous for c in seen.values()),
                                         arrive_s=elapsed, total_s=end - start))
            for sec in sorted({1, 5, 30, 91, 120, 181, cooldown}):
                if sec <= cooldown:
                    await asyncio.sleep(max(0, end + sec - perf_counter()))
                    row['cooldown'].append(dict(at_s=perf_counter() - end, **sample()))
    if live:
        raise ValueError('live upstream after stop')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path, nargs='?')
    p.add_argument('-c', type=int, default=128)
    p.add_argument('--rounds', type=int, default=6)
    p.add_argument('--cooldown', type=int, default=1)
    args = p.parse_args()
    if min(args.c, args.rounds, args.cooldown) < 1:
        p.error('positive concurrency, rounds and cooldown required')
    arms = [('base', args.base.resolve())]
    if args.candidate:
        arms.append(('candidate', args.candidate.resolve()))
    hashes = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in arms}
    for pair in range(1, args.rounds + 1):
        for name, binary in [('direct', None), *arms]:
            row = dict(arm=name, pair=pair, sha256=hashes, os=platform.platform(), count=args.c,
                       cooldown_s=args.cooldown)
            try:
                # 直连没有连接池，单独确认测试端确实关完了所有连接，不等长空闲窗口。
                asyncio.run(measure(binary, args.c, args.cooldown if binary else 1, row))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
