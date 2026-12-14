"""默认重试、心跳和断连回收：python recovery.py BASE [CANDIDATE] --rounds 6 -c 4

每个成功请求先遇到四次 503（越过三次立即重试），第五次上游等所有客户端看见第一拍才放行。
另有两个客户端在上游已收全正文后断开，分别覆盖普通和保活通道。--cycles 在同一进程内重复。
每轮独立临时 home、回环地址；每份请求略大于内存驻留上限，既测重放也检查临时文件归还。
"""

import argparse
import asyncio
from collections import Counter
import hashlib
import json
from pathlib import Path
import platform
from time import perf_counter

from inflight import HOST, instance, message, snapshot, watchdog_pid


BEAT = b': keepalive\n\n'


async def measure(binary, count, cycles, row):
    # 路径与正文都带序号。重放的每一份都核对，不能只检查最后传回客户端的结果。
    def payload(i):
        return (b'{"id":%d,"padding":"' % i).ljust(1024 * 1024, b'a') + b'"}'

    def reply(i):
        return b'data: {"id":%d}\n\ndata: [DONE]\n\n' % i

    async def client(i):
        reader, writer = await asyncio.open_connection(HOST, port)
        try:
            body = payload(i)
            accept = 'application/json' if i == count else 'text/event-stream'
            sent[i] = perf_counter()
            writer.write(f'POST /bench/{i} HTTP/1.1\r\nHost: {HOST}:{port}\r\nAccept: {accept}\r\n'
                         f'Content-Type: application/json\r\nContent-Length: {len(body)}\r\n'
                         'Connection: close\r\n\r\n'.encode())
            writer.write(body)
            await writer.drain()
            del body
            if i >= count:
                await ready.wait()
                cancelled[i] = perf_counter()
                return
            head = await reader.readuntil(b'\r\n\r\n')
            heads[i] = perf_counter() - sent[i]
            if (head.split()[1] != b'200' or b'text/event-stream' not in head.lower()
                    or b'transfer-encoding: chunked' not in head.lower()):
                raise ValueError(f'wrong stream head {i}')
            body = bytearray()
            while (length := int(await reader.readline(), 16)):
                body.extend(await reader.readexactly(length))
                if await reader.readexactly(2) != b'\r\n':
                    raise ValueError('bad chunk boundary')
                if i not in beats and len(body) >= len(BEAT):
                    if body != BEAT:
                        raise ValueError(f'wrong first heartbeat {i}')
                    beats[i] = perf_counter()
                    if len(beats) == count:
                        if not ready.is_set():
                            raise ValueError('retry has not reached the held response before first beat')
                        release.set()
            if (await reader.readline() != b'\r\n' or await reader.read(1)
                    or body != BEAT + reply(i)):
                raise ValueError(f'incomplete or repeated delivery {i}')
            done[i] = perf_counter()
        finally:
            writer.close()

    async def mock(reader, writer):
        try:
            line, body = await message(reader)
            i = int(line.split()[1].split(b'/')[-1])
            if (line != f'POST /bench/{i} HTTP/1.1\r\n'.encode() or not 0 <= i < count + 2
                    or body != payload(i)):
                raise ValueError(f'wrong upload {i}')
            del body
            attempts[i] += 1
            if i < count and attempts[i] <= 4:
                writer.write(b'HTTP/1.1 503 Busy\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy')
                await writer.drain()
                return
            waiting[i] = perf_counter()
            if len(waiting) == count + 2:
                # 发出断开信号之前确认每个请求都已溢写，否则清理检验可能空过。
                files = list(home.rglob('*.spooltmp'))
                if len(files) != count + 2:
                    raise ValueError(f'expected {count + 2} request spools, got {len(files)}')
                ready.set()
            if i >= count:
                # 不主动关上游连接，以实际收到 EOF 或 RST 的时间计取消延迟。
                try:
                    if await reader.read(1):
                        raise ValueError('unexpected data on cancelled request')
                except ConnectionResetError:
                    pass
                closed[i] = perf_counter()
                return
            await release.wait()
            data = reply(i)
            writer.write(b'HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n'
                         b'Connection: close\r\nContent-Length: %d\r\n\r\n' % len(data) + data)
            await writer.drain()
        finally:
            writer.close()

    def accept(reader, writer):
        tasks.create_task(mock(reader, writer))

    async with await asyncio.start_server(accept, HOST, 0) as server:
        with instance(binary, server.sockets[0].getsockname()[1], 'retry') as (pid, port, home):
            # 末轮出错或退出失败也留下此前各轮数据做诊断；整行有 failure，不参与成功对照。
            row.update(idle=snapshot(pid), cycles=[])
            for _ in range(cycles):
                sent, cancelled, heads, beats, done = {}, {}, {}, {}, {}
                attempts, waiting, closed = Counter(), {}, {}
                ready, release = asyncio.Event(), asyncio.Event()
                async with asyncio.timeout(40), asyncio.TaskGroup() as tasks:
                    for i in range(count + 2):
                        tasks.create_task(client(i))
                await asyncio.sleep(.25)
                if any(home.rglob('*.spooltmp')) or set(closed) != set(cancelled):
                    raise ValueError('spool or upstream connection left after disconnect')
                if attempts != Counter({i: 5 if i < count else 1 for i in range(count + 2)}):
                    raise ValueError(f'wrong upstream counts {attempts}')
                guard = watchdog_pid(home)
                row['cycles'].append(dict(
                    verified=count, attempts=sum(attempts.values()), head_s=list(heads.values()),
                    retry_s=[waiting[i] - sent[i] for i in range(count)],
                    heartbeat_s=[beats[i] - sent[i] for i in range(count)],
                    drain_s=max(done.values()) - max(beats.values()),
                    disconnect_s=[closed[i] - cancelled[i] for i in (count, count + 1)],
                    settled=snapshot(pid), watchdog=snapshot(guard) if guard else None))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path, nargs='?')
    p.add_argument('-c', type=int, default=4)
    p.add_argument('--cycles', type=int, default=1)
    p.add_argument('--rounds', type=int, default=6)
    args = p.parse_args()
    if min(args.c, args.cycles, args.rounds) < 1:
        p.error('positive counts required')
    arms = [('base', args.base)]
    if args.candidate:
        arms.append(('candidate', args.candidate))
    digests = {key: hashlib.sha256(path.read_bytes()).hexdigest() for key, path in arms}
    for n in range(args.rounds):
        for name, path in arms:
            row = dict(arm=name, sha256=digests[name], pair=n+1, os=platform.platform(), count=args.c)
            try:
                asyncio.run(measure(path.resolve(), args.c, args.cycles, row))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
