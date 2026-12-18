"""后台就绪、同端口重启和停止。每个版本独立 home 和看护者，不混用前台数据。

python background.py BASE [CANDIDATE] --rounds 30
每臂先跑一次完整预热、确认看护者在任，再交替测有看护者时的热启动。用新进程唯一的
请求计数与实例标识核对第一份响应；退出另等系统进程对象，不把管道消失当成进程已退。
另跑 --adopted：看护者每秒扫描，重启前先等日志确认收养了这个 PID。Linux 可另加
--adoption-delay-ms 875，让重启靠近下一次进程退出检查，不把这段等待算进重启。若命令报旧进程
未退而实测换代成功，保留失败行并继续核对后续轮次，整组仍以非零退出，不算提速。
--drain-ms 1500 在 stop 时再保留一份上游请求。确认实例删除期望记录后才开始等待，
另计上游放行到 stop 返回的间隔，以及发起 stop 到放行前服务进程的 CPU 和写入。
"""

import argparse
from contextlib import closing, contextmanager, ExitStack
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import platform
import re
import socket
import subprocess
import sys
import tempfile
from threading import Event, Thread
from time import perf_counter, sleep

from connections import idle_counters
from inflight import HOST, isolated_env, watchdog_pid, snapshot


class Echo(BaseHTTPRequestHandler):
    def do_POST(self):
        data = self.rfile.read(int(self.headers['content-length']))
        self.server.received.append((self.path, data))
        if self.path == '/drain':
            # 先收全上传才允许发 stop。实例处理非保留式 shutdown 时先删期望记录再应答，
            # 用这个信号排除 CLI 启动耗时，也不会为确认状态另起一个干扰 CPU 计量的命令。
            self.server.arrived.set()
            deadline = perf_counter() + 5
            while self.server.desired.exists():
                if perf_counter() >= deadline:
                    raise TimeoutError('stop did not retire the desired state')
                sleep(.002)
            start = perf_counter()
            while (remaining := self.server.drain_ms / 1000 - (perf_counter() - start)) > 0:
                sleep(remaining)
            after, _ = idle_counters(self.server.pid)
            self.server.drained = start, after, perf_counter()
        self.send_response_only(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


@contextmanager
def observe(pid):
    # 只观察在任时取得的进程，不按进程名查找或终止。Linux 的 pidfd 在进程变为僵尸时
    # 也会就绪，不依赖外部进程何时收割已分离的子进程。
    if sys.platform == 'linux':
        import select
        fd = os.pidfd_open(pid)
        try:
            def wait():
                if not select.select([fd], [], [], 5)[0]:
                    raise TimeoutError('process did not exit')
            yield wait
        finally:
            os.close(fd)
    else:
        import psutil
        process = psutil.Process(pid)
        yield lambda: process.wait(5)


def command(binary, env, *args, row=None):
    if row is not None and sys.platform == 'linux':
        import resource
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
    out = subprocess.run([binary, *args, '--json'], env=env, timeout=50, capture_output=True)
    end = perf_counter()
    # 这里唯一收割的子进程是命令行，已分离的新旧实例和看护者都不在这个 CPU 数里。
    if row is not None and sys.platform == 'linux':
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        row.setdefault('cli_cpu', {})[args[0]] = ((after.ru_utime - before.ru_utime)
                                                  + (after.ru_stime - before.ru_stime))
    doc = json.loads(out.stdout)
    if out.returncode:
        # 只允许在已收养的专项里继续观察这一种误报。照样核对接管、回显和回收；若旧实例
        # 真没退、缺少新代或其他命令失败，不能安全继续，立即中止并保留该轮。
        if args[0] == 'restart' and row['adopted'] and out.returncode == 1:
            item, = doc['results']
            error = item['error']
            if (item['outcome'] == 'failed' and str(item['port']) == args[1]
                    and error['code'] == 'stop_failed' and error['details']['reason'] == 'still_running'):
                row['failure'] = 'restart: stop_failed/still_running'
                return doc, end
        raise RuntimeError(args[0], out.returncode, out.stdout[-512:], out.stderr[-512:])
    return doc, end


def wait_guard(home):
    deadline = perf_counter() + 5
    while not (pid := watchdog_pid(home)):
        if perf_counter() >= deadline:
            raise RuntimeError('no watchdog')
        sleep(.05)
    return pid


@contextmanager
def workspace(binary, server, adopted):
    with tempfile.TemporaryDirectory(prefix='apbg-') as tmp:
        home = Path(tmp).resolve()
        env = isolated_env(home)
        env.pop('APROXY_WATCHDOG_SCAN_SECS', None)
        # 重启要回到同一端口。只为这轮配置保留一份回环地址；若空档内被抢占，启动失败
        # 就作废整组。控制端点按刚创建的 home 寻址，永不向未核对的服务发送停止请求。
        with socket.socket() as sock:
            sock.bind((HOST, 0))
            port = sock.getsockname()[1]
        config = home / 'config.toml'
        config.write_text(f'listen_addr="{HOST}:{port}"\nbase_url="http://{HOST}:{server.server_port}"\n'
                          'delivery="retry"\n', encoding='utf-8')
        guard = None
        try:
            if adopted:
                # 默认的分离进程不继承标准输出。这个档单独启动同版本的看护者，保存收养日志，
                # 不依赖固定延时来推断收养。首个 start 之前就确认是它在任。
                with (home / 'guard.log').open('xb') as log:
                    guard = subprocess.Popen([binary, '__watchdog', '--home', home], stdout=log,
                                             stderr=subprocess.STDOUT,
                                             env=dict(env, APROXY_WATCHDOG_SCAN_SECS='1', NO_COLOR='1'))
                if wait_guard(home) != guard.pid:
                    raise RuntimeError('unexpected watchdog')
            yield home, env, port, config
        finally:
            record = home / 'run' / f'{port}.instance.json'
            if record.exists():
                info = json.loads(record.read_bytes())
                if info['listen_addr'] != f'{HOST}:{port}' or not Path(info['config_path']).samefile(config):
                    raise RuntimeError('unexpected run during cleanup')
                with observe(info['pid']) as wait:
                    command(binary, env, 'stop', str(port))
                    wait()
            # 仅在所有实例测完、停妥之后缩短自己的空闲退出时间。直接子进程由这里收割，
            # 分离的看护者则另等系统退出信号。
            with ExitStack() as stack:
                pid = watchdog_pid(home)
                if pid:
                    if not guard:
                        wait = stack.enter_context(observe(pid))
                    with (home / 'settings.json').open('x') as settings:
                        json.dump({'watchdog': {'idle_exit_secs': 1}}, settings)
                    deadline = perf_counter() + 75
                    while (home / 'run' / 'watchdog.json').exists():
                        if perf_counter() >= deadline:
                            raise TimeoutError('watchdog did not retire')
                        sleep(.1)
                    if not guard:
                        wait()
                if guard and guard.wait(5):
                    raise RuntimeError('watchdog failed')


def measure(binary, workspace, server, row):
    home, env, port, config = workspace
    timing = row['background'] = {}
    identities = row['runs'] = []
    log = home / 'guard.log'
    offset = log.stat().st_size if row['adopted'] else 0
    with ExitStack() as stack:
        for op in ('start', 'restart'):
            payload = (b'{"op":"' + op.encode() + b'","pad":"').ljust(1022, b'x') + b'"}'
            begin = perf_counter()
            doc, end = command(binary, env, op, config if op == 'start' else str(port), row=row)
            timing[op] = end - begin
            item, = [doc] if op == 'start' else doc['results']
            if 'failure' not in row and (item['outcome'] != op + 'ed' or item['port'] != port):
                raise RuntimeError('unexpected startup result', item['outcome'])
            # 首次回显之前不先跑 status，也不重发；在计时外核对响应确属这次新进程。
            conn = HTTPConnection(HOST, port, timeout=5)
            try:
                conn.request('POST', '/ready', payload, {'Content-Type': 'application/json'})
                reply = conn.getresponse()
                if reply.status != 200 or reply.read() != payload:
                    raise ValueError('wrong response')
                timing[op + '_first'] = perf_counter() - begin
            finally:
                conn.close()
            if server.received != [('/ready', payload)]:
                raise ValueError('wrong or repeated upstream request')
            server.received.clear()
            status, _ = command(binary, env, 'status')
            live, = status['instances']
            info = live['instance']
            pid, run = info['pid'], info['instance_id']
            # 成功透传不加代理的错误响应头。以核过对端身份的控制应答确认确实是这个新进程
            # 服务了刚才那一个请求，而不是碰巧有另外一个服务在同一端口回了 200。
            activity = live['status']['activity']
            if (status['unreadable'] or live['liveness'] != 'live' or live['status']['state'] != 'serving'
                    or live['port'] != port or not run or not Path(info['config_path']).samefile(config)
                    or activity['requests_total'] != 1 or activity['retries_total'] != 0):
                raise ValueError('unexpected run identity or activity', op, live['liveness'],
                                 live['port'], activity['requests_total'], activity['retries_total'])
            if op == 'start':
                if doc['pid'] != pid or doc['instance']['instance']['instance_id'] != run:
                    raise ValueError('wrong start identity')
            else:
                wait()
                if run == identities[0][1]:
                    raise ValueError('restart did not replace the run')
                row['replacement'] = info['launch_reason']
            wait = stack.enter_context(observe(pid))
            identities.append([pid, run])
            row[op + '_memory'] = snapshot(pid)
            if op == 'start' and row['adopted']:
                deadline = perf_counter() + 6
                pattern = rb'Watchdog adopted instance.*\bport=%d\b.*\bpid=%d\b' % (port, pid)
                while not re.search(pattern, log.read_bytes()[offset:]):
                    if perf_counter() >= deadline:
                        raise TimeoutError('no adoption of the current run')
                    sleep(.025)
                row['adopted_pid'] = pid
                if row['adoption_delay_ms']:
                    sleep(row['adoption_delay_ms'] / 1000)
        if row['drain_ms']:
            server.desired = home / 'run' / f'{port}.restore.json'
            if not server.desired.is_file():
                raise RuntimeError('missing desired state before stop')
            server.pid, server.arrived, server.drained = pid, Event(), None
            payload = b'{"drain":"' + b'x' * 1012 + b'"}'
            tail = stack.enter_context(closing(HTTPConnection(HOST, port, timeout=15)))
            tail.request('POST', '/drain', payload, {'Content-Type': 'application/json', 'Connection': 'close'})
            if not server.arrived.wait(5):
                raise TimeoutError('upstream did not receive the last request')
            before, _ = idle_counters(pid)
        begin = perf_counter()
        doc, end = command(binary, env, 'stop', str(port), row=row)
        timing['stop'] = end - begin
        result, = doc['results']
        if result['outcome'] != 'stopped' or result['port'] != port:
            raise RuntimeError('unexpected stop result')
        wait()
        timing['stopped'] = perf_counter() - begin
        if any((home / 'run' / f'{port}.{kind}.json').exists() for kind in ('instance', 'restore')):
            raise RuntimeError('stale instance or restore record')
        row['verified'] = 2
        if row['drain_ms']:
            # 连接只收 1 KiB。等进程退出再读回显，既核对完整交付，又不把读者调度延迟
            # 加到命令耗时上。CPU 只涵盖放行之前，不能当作服务整个退出阶段的成本。
            reply = tail.getresponse()
            if (reply.status != 200 or reply.read() != payload or server.received != [('/drain', payload)]
                    or server.drained is None):
                raise ValueError('wrong, repeated or incomplete final request')
            server.received.clear()
            start, after, release = server.drained
            if not begin < start < release <= end:
                raise ValueError('stop returned before drain')
            timing.update(retired=start - begin, released=release - begin)
            row['draining'] = {k: after[k] - v for k, v in before.items()}
            row['verified'] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base', type=Path)
    parser.add_argument('candidate', type=Path, nargs='?')
    parser.add_argument('--rounds', type=int, default=30)
    parser.add_argument('--adopted', action='store_true')
    parser.add_argument('--adoption-delay-ms', type=int, default=0)
    parser.add_argument('--drain-ms', type=int, default=0)
    args = parser.parse_args()
    if not 0 <= args.drain_ms <= 8000:
        parser.error('--drain-ms must leave time within the 10 s grace period (0..8000)')
    if args.adoption_delay_ms < 0 or (args.adoption_delay_ms and not args.adopted):
        parser.error('--adoption-delay-ms requires --adopted and a nonnegative delay')
    if args.rounds < 1 or sys.platform not in ('linux', 'win32'):
        parser.error('positive rounds and Linux with pidfd or Windows with psutil required')
    arms = [('base', args.base.resolve())]
    if args.candidate:
        arms.append(('candidate', args.candidate.resolve()))
    with HTTPServer((HOST, 0), Echo) as server, ExitStack() as stack:
        server.received = []
        server.drain_ms = args.drain_ms
        thread = Thread(target=server.serve_forever)
        thread.start()
        stack.callback(thread.join)
        stack.callback(server.shutdown)
        work, hashes, guards = {}, {}, {}
        failed = False
        for key, binary in arms:
            hashes[key] = hashlib.sha256(binary.read_bytes()).hexdigest()
            work[key] = stack.enter_context(workspace(binary, server, args.adopted))
        for pair in range(args.rounds + 1):
            for key, binary in arms:
                row = dict(arm=key, sha256=hashes[key], pair=pair, os=platform.platform(),
                           count=3 if args.drain_ms else 2, drain_ms=args.drain_ms,
                           delivery='retry', warmup=1, adopted=args.adopted,
                           adoption_delay_ms=args.adoption_delay_ms)
                try:
                    if hashlib.sha256(binary.read_bytes()).hexdigest() != hashes[key]:
                        raise RuntimeError('binary changed')
                    measure(binary, work[key], server, row)
                    if not pair:
                        guards[key] = wait_guard(work[key][0])
                    elif watchdog_pid(work[key][0]) != guards[key]:
                        raise RuntimeError('watchdog changed')
                except Exception as e:
                    print(json.dumps(row | {'failure': repr(e)}), flush=True)
                    raise
                # 预热不是计时样本，但若失败也不能无声消失。第 1 对仍从基线开始。
                if pair or 'failure' in row:
                    print(json.dumps(row), flush=True)
                failed |= 'failure' in row
            if pair:
                arms.reverse()
    if failed:
        sys.exit(1)


if __name__ == '__main__':
    main()
