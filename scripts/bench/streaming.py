"""分开计时 SSE 响应头、正文首字节、首事件与收尾，逐份核对所有字节。

python streaming.py BASE [CANDIDATE] --rounds 6 -c 4 [--ordinary | --delivery forward]
默认每 3 ms 一条，先发一个字节。另跑 --events 128 --interval-ms 0 测接近 1 MiB 的内存回放。
--format-echo 指定编译好的 format-echo，逐流验证 open 和 close 的标记，以及中间每个事件。
直连、代理共用同一对回环读写端。时间是测试客户端的观测，不是抓包或服务端 CPU 时间。
"""

import argparse
import asyncio
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import platform
from time import perf_counter, sleep

from inflight import HOST, instance, message


# 刻意与 8 KiB 回放块错开；一条 HTTP 块可能只有半条事件，也可能一次交付多条。
EVENT = 8191
STOP = b'data: [DONE]\n\n'


async def measure(binary, args, row):
    def upload(i):
        return b'{"id":%d}' % i

    def payload(i):
        return b''.join((b'data: {"id":%d,"seq":%d,"text":"' % (i, j)).ljust(EVENT - 4, b'x')
                        + b'"}\n\n' for j in range(args.events)) + STOP

    # stream-echo 的 open 和 close 分别补一对方括号。上游只发里面的原文；即便出错时
    # 代理透传的每个事件都正确，少任一标记仍算失败。预先准备切片，计时中不复制整条流。
    config = ''
    if binary and args.format_echo:
        program = json.dumps(str(args.format_echo), ensure_ascii=False)
        config = (f'[[format]]\nname="bench"\ncommand={program}\nargs=["stream-echo"]\n'
                  'stages=["stream"]\nprocess="persistent"\n')
    prefix = int(bool(config))
    expected = [memoryview(b'[' + payload(i) + b']' if config else payload(i)) for i in range(args.c)]
    replies = [view[1:-1] for view in expected] if config else expected
    seen, upstream, timings = set(), {}, {}

    async def mock(reader, writer):
        try:
            line, body = await message(reader)
            i = int(line.split()[1].split(b'/')[-1])
            if (line != f'POST /bench/{i} HTTP/1.1\r\n'.encode() or not 0 <= i < args.c
                    or i in seen or body != upload(i)):
                raise ValueError(f'wrong or repeated upload {i}')
            seen.add(i)
            writer.write(b'HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n'
                         b'Connection: close\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nd\r\n')
            start = perf_counter()
            for j in range(1, args.events + 1):
                delay = start + args.interval_ms * j / 1000 - perf_counter()
                if delay > 0:
                    # Windows 上事件循环的时钟可能粗至 15.625 ms，asyncio.sleep(3 ms)
                    # 可能提前返回。在线程中等到绝对计划点，不阻塞客户端的读与计时。
                    await asyncio.to_thread(sleep, delay)
                if j == 1:
                    first_sent = perf_counter()
                part = replies[i][max(1, (j - 1) * EVENT):j * EVENT]
                writer.write(b'%x\r\n' % len(part))
                writer.write(part)
                writer.write(b'\r\n')
                await writer.drain()
            # 以开始写结束标记为界，和客户端共用单调时钟，不用两个系统的挂钟作差。
            upstream[i] = start, first_sent, perf_counter()
            writer.write(b'%x\r\n' % len(STOP) + STOP + b'\r\n0\r\n\r\n')
            await writer.drain()
        finally:
            writer.close()

    async def client(i):
        reader, writer = await asyncio.open_connection(HOST, port)
        try:
            accept = 'application/json' if args.ordinary else 'text/event-stream'
            data = upload(i)
            req = (f'POST /bench/{i} HTTP/1.1\r\nHost: {HOST}:{port}\r\nAccept: {accept}\r\n'
                   f'Content-Type: application/json\r\nContent-Length: {len(data)}\r\n'
                   'Connection: close\r\n\r\n').encode() + data
            sent = perf_counter()
            writer.write(req)
            await writer.drain()
            header = await reader.readuntil(b'\r\n\r\n')
            head = perf_counter()
            if (header.split()[1] != b'200' or b'text/event-stream' not in header.lower()
                    or b'transfer-encoding: chunked' not in header.lower()):
                raise ValueError(f'wrong stream head {i}')
            events = []
            offset = 0
            while length := int(await reader.readline(), 16):
                # 不等整块到齐再给首字节计时。已读前缀逐段与原文核对，避免多攒一份响应。
                while length:
                    part = await reader.read(length)
                    arrived = perf_counter()
                    if not part or part != expected[i][offset:offset + len(part)]:
                        raise ValueError(f'wrong response {i} at byte {offset}')
                    if not offset:
                        first = arrived
                    offset += len(part)
                    length -= len(part)
                    while len(events) < (offset - prefix) // EVENT:
                        events.append(arrived)
                if await reader.readexactly(2) != b'\r\n':
                    raise ValueError('bad chunk boundary')
            if (offset != len(expected[i]) or len(events) != args.events
                    or await reader.readline() != b'\r\n' or await reader.read(1)):
                raise ValueError(f'incomplete stream {i}')
            start, first_sent, end = upstream[i]
            if first_sent < start + args.interval_ms / 1000 or end < start + args.events * args.interval_ms / 1000:
                raise ValueError(f'upstream ran ahead of schedule for {i}')
            if binary and args.delivery == 'retry' and first < end:
                raise ValueError(f'retry leaked unverified bytes for {i}')
            timings[i] = dict(head=head - sent, first=first - sent, event=events[0] - sent,
                              max_gap=max(b - a for a, b in zip(events, events[1:])),
                              last=arrived - sent, tail=arrived - end, bytes=offset,
                              send_first=first_sent - start, send_last=end - start)
        finally:
            writer.close()

    def accept(reader, writer):
        tasks.create_task(mock(reader, writer))

    async with await asyncio.start_server(accept, HOST, 0, start_serving=False) as server:
        upstream_port = server.sockets[0].getsockname()[1]
        with instance(binary, upstream_port, args.delivery, format_config=config) if binary else nullcontext() as proxy:
            port = proxy[1] if proxy else upstream_port
            await asyncio.sleep(.15)
            async with asyncio.timeout(12), asyncio.TaskGroup() as tasks:
                await server.start_serving()
                for i in range(args.c):
                    tasks.create_task(client(i))
            server.close()
            if seen != set(range(args.c)) or timings.keys() != seen:
                raise ValueError('not all requests completed')
            row.update(verified=len(seen), streams=[timings[i] for i in range(args.c)])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path, nargs='?')
    p.add_argument('--delivery', choices=['retry', 'forward'], default='retry')
    p.add_argument('--ordinary', action='store_true', help='不声明要流，响应仍为 SSE')
    p.add_argument('--format-echo', type=Path, help='用 stream-echo 核验逐块转换与收尾')
    p.add_argument('--events', type=int, default=32)
    p.add_argument('--interval-ms', type=int, default=3)
    p.add_argument('--rounds', type=int, default=6)
    p.add_argument('-c', type=int, default=4)
    args = p.parse_args()
    if min(args.c, args.rounds) < 1 or args.events < 2 or not 0 <= args.interval_ms * args.events <= 10000:
        p.error('positive counts, at least two events and a schedule within ten seconds required')
    arms = [('base', args.base.resolve())]
    if args.candidate:
        arms.append(('candidate', args.candidate.resolve()))
    hashes = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in arms}
    if args.format_echo:
        if any(k.startswith('ECHO_') for k in os.environ):
            p.error('unset format-echo fixture environment variables before measuring')
        args.format_echo = args.format_echo.resolve()
        hashes['format-echo'] = hashlib.sha256(args.format_echo.read_bytes()).hexdigest()
    for pair in range(1, args.rounds + 1):
        for name, binary in [('direct', None), *arms]:
            row = dict(arm=name, sha256=hashes, pair=pair, os=platform.platform(), count=args.c,
                       delivery=args.delivery, ordinary=args.ordinary, interval_ms=args.interval_ms,
                       events=args.events, event_bytes=EVENT, stop_bytes=len(STOP))
            try:
                asyncio.run(measure(binary, args, row))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
