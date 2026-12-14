"""Linux 双核隔离测试：一个 CPU 给代理，另一个给模拟上游和压测端。

  cargo build --release --locked --no-default-features --example loadgen --example mock_upstream
  python3 scripts/bench/small.py BASE CANDIDATE --tools target/release/examples -c 4 -n 30000
省略 CANDIDATE 可以单测基线。另加 --rate 3000 可按固定速率发出这批请求。
先在有内存与进程数上限的测试环境中跑低档，再逐档提高负载；不要在生产环境压测。
"""

import argparse
from contextlib import contextmanager, nullcontext
import hashlib
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import platform
import resource
import selectors
import subprocess

from inflight import HOST, instance, snapshot


def counters(pid):
    # /proc/<pid>/stat 的第 14、15 项是进程所有线程的用户态和内核态时钟滴答。
    # comm 可能含空格或括号；从最后的 ')' 之后（第 3 项）开始编号。
    proc = Path(f'/proc/{pid}')
    stat = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
    io = {k: int(v) for k, v in (line.split(':') for line in (proc / 'io').read_text().splitlines())}
    return dict(user_ticks=int(stat[11]), system_ticks=int(stat[12]), **io)


@contextmanager
def mock(binary):
    # 一个独立进程一轮，启动时打印出系统分配的回环端口。退出只处理手里的这个子进程。
    with subprocess.Popen([binary, '0'], stderr=subprocess.PIPE) as child:
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(child.stderr, selectors.EVENT_READ)
                if not ready.select(timeout=10):
                    raise TimeoutError('mock startup')
            banner = child.stderr.readline().decode().strip()
            prefix = f'mock-upstream listening on {HOST}:'
            if not banner.startswith(prefix):
                raise RuntimeError(banner)
            yield int(banner[len(prefix):]), child.pid
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(5)


def load(tool, target, count, concurrency, rate=None):
    cmd = [tool, '--target', f'http://{HOST}:{target}', '--small', '-n', str(count),
           '-c', str(concurrency), '--timeout-secs', '30']
    if rate:
        cmd.extend(['--rate', str(rate)])
    env = {k: v for k, v in os.environ.items() if not k.lower().endswith('_proxy')}
    out = subprocess.run(cmd, env=env | {'NO_PROXY': '*'}, capture_output=True, check=True,
                         timeout=90 + (count / rate if rate else 0))
    result = json.loads(out.stdout)
    if result['failed'] or result['ok'] != count or result['bytes_rx_mb'] != count / 1024:
        raise RuntimeError(result, out.stderr[-1024:])
    return result


def measure(binary, args, cpus):
    proxy_cpu, tools_cpu = cpus
    os.sched_setaffinity(0, {tools_cpu})
    with mock(args.tools / 'mock_upstream') as (upstream, mock_pid):
        # 在拉起进程之前绑核，使它的运行时和子线程一开始就看到相同的 CPU 额度。
        os.sched_setaffinity(0, {proxy_cpu})
        with instance(binary, upstream, args.delivery) if binary else nullcontext() as proxy:
            os.sched_setaffinity(0, {tools_cpu})
            target = proxy[1] if proxy else upstream
            tool = args.tools / 'loadgen'
            warmup = 2000
            load(tool, target, warmup, 4)
            if proxy:
                pid = proxy[0]
                before = snapshot(pid)
                first = counters(pid)
            # 两个长驻进程还活着；这段时间唯一退出并被回收的子进程是压测端。
            server = counters(mock_pid)
            prior = resource.getrusage(resource.RUSAGE_CHILDREN)
            result = load(tool, target, args.requests, args.concurrency, args.rate)
            usage = resource.getrusage(resource.RUSAGE_CHILDREN)
            now = counters(mock_pid)
            result.update(loadgen_cpu_us=((usage.ru_utime - prior.ru_utime)
                                          + (usage.ru_stime - prior.ru_stime)) * 1e6 / result['ok'],
                          mock_cpu_us=sum(now[k] - server[k] for k in ('user_ticks', 'system_ticks'))
                          * 1e6 / os.sysconf('SC_CLK_TCK') / result['ok'])
            if proxy:
                diff = {k: v - first[k] for k, v in counters(pid).items()}
                result.update(before=before, after=snapshot(pid), delta=diff,
                              cpu_us=(diff['user_ticks'] + diff['system_ticks']) * 1e6
                              / os.sysconf('SC_CLK_TCK') / result['ok'])
                # VmHWM 是从进程启动开始的驻留峰值，不是 PSS，也不与预热结束时的 PSS 相减。
                status = Path(f'/proc/{pid}/status').read_text().splitlines()
                result['peak_rss'] = next(int(line.split()[1]) * 1024 for line in status
                                          if line.startswith('VmHWM:'))
            # 计数从模拟上游直读，不给代理多加一次请求。预热跟正式负载都不应有重发。
            check = HTTPConnection(HOST, upstream, timeout=5)
            try:
                check.request('GET', '/bench/count')
                count = int(check.getresponse().read())
                if count != warmup + args.requests:
                    raise RuntimeError(f'expected {warmup + args.requests} upstream requests, got {count}')
                result.update(upstream_requests=count, warmup=warmup)
            finally:
                check.close()
            return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path, nargs='?')
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--delivery', choices=['retry', 'forward'], default='retry')
    p.add_argument('-c', '--concurrency', type=int, default=4)
    p.add_argument('-n', '--requests', type=int, default=30000)
    p.add_argument('--rate', type=int)
    p.add_argument('--rounds', type=int, default=6)
    args = p.parse_args()
    cpus = sorted(os.sched_getaffinity(0))[:2]
    if len(cpus) < 2 or min(args.requests, args.concurrency, args.rounds) < 1:
        p.error('requires two CPUs and positive counts')
    if args.rate is not None and args.rate < 1:
        p.error('rate must be positive')
    args.tools = args.tools.resolve()
    arms = [('base', args.base.resolve())]
    if args.candidate:
        arms.append(('candidate', args.candidate.resolve()))
    digests = {key: hashlib.sha256(path.read_bytes()).hexdigest() for key, path in arms}
    for tool in ('loadgen', 'mock_upstream'):
        digests[tool] = hashlib.sha256((args.tools / tool).read_bytes()).hexdigest()

    # 直连用于判断压测端是否到顶，不是把它的耗时从每个百分位上直接相减。
    for n in range(args.rounds):
        for name, binary in [('direct', None), *arms]:
            row = dict(arm=name, pair=n+1, sha256=digests, os=platform.platform(), cpus=cpus,
                       delivery=args.delivery, count=args.requests, concurrency=args.concurrency,
                       rate=args.rate, ticks_per_sec=os.sysconf('SC_CLK_TCK'))
            try:
                row.update(measure(binary, args, cpus))
            except Exception as e:
                print(json.dumps(row | {'failure': repr(e)}), flush=True)
                raise
            print(json.dumps(row), flush=True)
        arms.reverse()


if __name__ == '__main__':
    main()
