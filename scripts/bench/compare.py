"""核对交替测量的 JSONL 并按负载分组。例：python compare.py samples.jsonl BASE CANDIDATE

--rounds 指预定的对数，包括第一次和最后一次；测量中断、失败、交付数不符或版本混杂都不能
只取成功的部分。输出各版本中位数和范围，以及每对先算变化率、再取中位数和范围的结果。
--restart-outcomes 单独统计 background.py --adopted 的重启结果。仅在换代、两次回显和
回收都核实之后才计入 still_running 误报；不计算性能变化，不把失败从耗时中扣掉。
"""

import argparse
from collections import defaultdict
import hashlib
import json
from math import isfinite
from pathlib import Path
from statistics import median


def read_pairs(args, *, restart_outcomes=False):
    if args.rounds < 1:
        raise ValueError('positive rounds required')
    expected = {name: hashlib.sha256(getattr(args, name).read_bytes()).hexdigest()
                for name in ('base', 'candidate')}
    groups = defaultdict(list)
    for n, line in enumerate(args.samples.read_text(encoding='utf-8-sig').splitlines(), 1):
        row = json.loads(line)
        if restart_outcomes and ('background' not in row or row.get('adopted') is not True):
            raise ValueError(f'line {n}: expected an adopted restart')
        if 'failure' in row and not (restart_outcomes
                                     and row['failure'] == 'restart: stop_failed/still_running'
                                     and row.get('replacement') == 'watchdog'):
            raise ValueError(f"line {n}: {row['failure']}")
        count = row['count']
        # 直连与两臂共用同一对压测工具。按工具和环境分组，不把不同机器上的半对拼在一起。
        if 'background' in row:
            t = row['background']
            old, new = row['runs']
            adopted = row['adopted']
            # 早期收养组确认后立即重启。等待不同时间会改变重启和看护者各自抢先的比例。
            delay = row.get('adoption_delay_ms', 0)
            drain = row.get('drain_ms', 0)
            mem = 'pss' if 'pss' in row['start_memory'] else 'private_commit'
            valid = (row['sha256'] == expected[row['arm']] and row['verified'] == count == (3 if drain else 2)
                     and type(drain) is int and 0 <= drain <= 8000
                     and row['delivery'] == 'retry' and row['warmup'] == 1
                     and row['replacement'] in ('restart', 'watchdog') and isinstance(adopted, bool)
                     and type(delay) is int and delay >= 0 and (adopted or delay == 0)
                     and old[1] != new[1] and all(type(pid) is int and pid > 0 and isinstance(run, str)
                                                  and run for pid, run in (old, new))
                     and (row.get('adopted_pid') == old[0] if adopted else 'adopted_pid' not in row)
                     and all(0 < t[op] <= t[op + '_first'] and 0 < row[op + '_memory'][mem] < float('inf')
                             for op in ('start', 'restart'))
                     and 0 < t['stop'] <= t['stopped'] and all(map(isfinite, t.values())))
            if mem == 'pss':
                cpu = row['cli_cpu']
                valid = (valid and set(cpu) == {'start', 'restart', 'stop'}
                         and all(isfinite(x) and x >= 0 for x in cpu.values()))
            if drain:
                costs = row['draining']
                valid = (valid and 0 < t['retired'] < t['released'] <= t['stop']
                         and t['released'] - t['retired'] >= drain / 1000
                         and set(costs) == {'cpu_ns', 'writes', 'written'}
                         and all(type(v) is int and v >= 0 for v in costs.values()))
            else:
                valid = valid and 'draining' not in row and not {'retired', 'released'}.intersection(t)
            tool = ('background', mem, adopted, delay, drain)
        elif 'startup' in row:
            t = row['startup']
            valid = (row['sha256'] == expected[row['arm']] and row['verified'] == count == 1
                     and 0 < t['registry'] <= t['first'] and min(t['version'], t['status'], t['stop']) > 0
                     and (not row['cold'] or row['version_evicted_pages'] == row['foreground_evicted_pages'] > 0))
            split = 'server_exit' in t or 'stop_cli' in t
            if split:
                valid = (valid and min(t.get('server_exit', 0), t.get('stop_cli', 0)) > 0
                         and t['stop'] == max(t['server_exit'], t['stop_cli']))
            tool = ('startup', row['cold'], row['version'], split)
        elif 'streams' in row:
            streams = row['streams']
            size = row['event_bytes'] * row['events'] + row['stop_bytes']
            hashes = expected
            if 'format-echo' in row['sha256']:
                # 工具摘要与两臂一起分组；直连不经过 worker，不应多出开闭标记。
                hashes = expected | {'format-echo': row['sha256']['format-echo']}
                if row['arm'] != 'direct':
                    size += 2
            valid = (row['sha256'] == hashes and len(streams) == row['verified'] == count
                     and all(s['bytes'] == size and 0 <= s['send_first'] <= s['send_last'] <= s['last']
                             and 0 <= s['head'] <= s['first'] <= s['event'] <= s['last']
                             and 0 <= s['tail'] <= s['last'] and 0 <= s['max_gap'] <= s['last'] - s['event']
                             for s in streams))
            tool = ('streaming', row['ordinary'], row['events'], row['event_bytes'], row['stop_bytes'],
                    row['interval_ms'], hashes.get('format-echo'))
        elif 'waves' in row:
            waves = row['waves']
            direct = row['arm'] == 'direct'
            delay = 1 if direct else row['cooldown_s']
            valid = (row['sha256'] == expected
                     and [w['verified'] for w in waves] == [count, count, min(count, 4)]
                     and all(w['held']['upstream_open'] >= w['verified']
                             and 0 <= w['reused'] <= w['verified'] for w in waves)
                     and (not direct or not any(w['reused'] for w in waves))
                     and row['cooldown'] and row['cooldown'][-1]['at_s'] >= delay
                     and (not direct or not row['cooldown'][-1]['upstream_open']))
            duration = row.get('idle_secs', 0)
            for key in ('before_idle', 'after_idle'):
                if direct or not duration:
                    valid = valid and key not in row
                    continue
                window = row.get(key, {})
                valid = (valid and window.get('seconds', 0) >= duration > 0
                         and min(window[k] for k in ('cpu_ns', 'writes', 'written')) >= 0
                         and window['end']['threads'] > 0)
                if 'pss' in row['idle']['tools']:
                    valid = (valid and window['matched'] > 0 and window['voluntary'] >= 0
                             and min(window['retired'], window['added']) >= 0)
            tool = ('connections', row['cooldown_s'], duration)
        elif 'cycles' in row:
            # 每轮每个成功请求必须恰好重放四次；另两个中途取消的请求只能各到上游一次。
            cycles = row['cycles']
            valid = (row['sha256'] == expected[row['arm']] and cycles and all(
                c['verified'] == count and c['attempts'] == count * 5 + 2
                and len(c['disconnect_s']) == 2
                and all(len(c[k]) == count for k in ('retry_s', 'head_s', 'heartbeat_s'))
                for c in cycles))
            tool = ('recovery', len(cycles))
        elif 'verified' in row:
            valid = row['verified'] == count and row['sha256'] == expected[row['arm']]
            tool = ('inflight', row['stream'], row.get('upload_prefix'), row.get('response_prefix'))
        else:
            hashes = row['sha256']
            valid = (all(hashes[k] == v for k, v in expected.items())
                     and row['failed'] == 0 and row['ok'] == row['requests'] == count
                     and row['upstream_requests'] == count + row['warmup']
                     and row['bytes_rx_mb'] == count / 1024)
            cpu = [row['loadgen_cpu_us'], row['mock_cpu_us']]
            if row['arm'] != 'direct':
                cpu.append(row['cpu_us'])
            if 'timeline' in row:
                points = row['timeline'] or []
                steps = min(10, count) if row['rate'] else 0
                valid = (valid and len(points) == steps and all(
                    p['due'] == (i * count + steps - 1) // steps
                    and 0 <= p['completed'] <= p['started'] <= p['due']
                    and p['started'] - p['completed'] <= row['concurrency']
                    for i, p in enumerate(points, 1)) and all(
                    a[k] <= b[k] for a, b in zip(points, points[1:]) for k in ('started', 'completed')))
            if 'peaks' in row:
                peaks = row['peaks']
                if row['rate']:
                    valid = (valid and row.get('timeline') and peaks
                             and max(p['due'] - p['completed'] for p in points) <= peaks['backlog'] <= count
                             and max(p['due'] - p['started'] for p in points) <= peaks['not_started'] <= peaks['backlog']
                             and max(p['started'] - p['completed'] for p in points) <= peaks['in_flight']
                             <= min(row['concurrency'], peaks['backlog'])
                             and peaks['backlog'] <= peaks['not_started'] + peaks['in_flight'])
                else:
                    valid = valid and peaks is None
            tool = ('small', row['concurrency'], row['rate'], row['warmup'], tuple(row['cpus']),
                    row['ticks_per_sec'], hashes['mock_upstream'], hashes['loadgen'],
                    'timeline' in row, 'peaks' in row)
            if 'format' in row:
                stages = row['format'].split('-')
                tool += (tuple(stages), hashes['format-echo'])
                if row['arm'] == 'direct':
                    valid = valid and 'worker' not in row
                else:
                    w = row['worker']
                    cpu.append(w['cpu_us'])
                    valid = (valid and w['frames'] == count * len(stages)
                             and min(w['delta']['rchar'], w['delta']['wchar'], w['after']['pss']) > 0)
            valid = valid and all(isfinite(value) and value >= 0 for value in cpu)
        if not valid:
            raise ValueError(f'line {n}: wrong binary or incomplete delivery')
        delivery = 'retry' if tool[0] in ('recovery', 'connections') else row['delivery']
        groups[row['os'], delivery, count, tool].append(row)
    if not groups:
        raise ValueError('no samples')
    for (_, _, _, tool), rows in groups.items():
        order = []
        if restart_outcomes:
            # 第 0 对只保留失败臂，仍须在第 1 对之前、每臂至多一次且基线在前。
            for arm in ('base', 'candidate'):
                if any(r['pair'] == 0 and r['arm'] == arm and 'failure' in r for r in rows):
                    order.append((0, arm))
        for i in range(1, args.rounds + 1):
            if tool[0] in ('small', 'connections', 'streaming'):
                order.append((i, 'direct'))
            arms = ['base', 'candidate'] if i % 2 else ['candidate', 'base']
            order.extend((i, arm) for arm in arms)
        if [(r['pair'], r['arm']) for r in rows] != order:
            raise ValueError(f'expected {args.rounds} alternating pairs for {tool}, check order and gaps')
    return groups


def metrics(sample):
    if 'background' in sample:
        for key in ('start', 'start_first', 'restart', 'restart_first', 'stop', 'stopped'):
            yield key + ' ms', lambda r, k=key: 1000 * r['background'][k]
        mem = 'pss' if 'pss' in sample['start_memory'] else 'private_commit'
        for op in ('start', 'restart'):
            yield op + ' ' + mem + ' KiB', lambda r, k=op: r[k + '_memory'][mem] / 1024
        if 'cli_cpu' in sample:
            for op in ('start', 'restart', 'stop'):
                yield op + ' CLI CPU ms', lambda r, k=op: 1000 * r['cli_cpu'][k]
        if sample.get('drain_ms'):
            yield 'release to stop ms', lambda r: 1000 * (r['background']['stop'] - r['background']['released'])
            yield 'draining service CPU ms', lambda r: r['draining']['cpu_ns'] / 1e6
            for key in ('writes', 'written'):
                yield 'draining service ' + key, lambda r, k=key: r['draining'][k]
    elif 'startup' in sample:
        for key in ('version', 'registry', 'first', 'status', 'stop'):
            yield key + ' ms', lambda r, k=key: 1000 * r['startup'][k]
        if 'server_exit' in sample['startup']:
            yield 'server exit ms', lambda r: 1000 * r['startup']['server_exit']
            yield 'stop CLI ms', lambda r: 1000 * r['startup']['stop_cli']
            yield 'CLI after server ms', lambda r: 1000 * max(0, r['startup']['stop_cli'] - r['startup']['server_exit'])
        mem = 'pss' if 'pss' in sample['after_first'] else 'private_commit'
        yield 'after first ' + mem + ' KiB', lambda r: r['after_first'][mem] / 1024
        yield 'after first threads', lambda r: r['after_first']['threads']
        if 'read_bytes' in sample:
            yield 'foreground read KiB', lambda r: r['read_bytes'] / 1024
    elif 'streams' in sample:
        # 候选与直连各取每轮中位数。单独列出轮内最慢一条，不拿小样本的最大值当 p99。
        for key in ('send_first', 'send_last', 'head', 'first', 'event', 'max_gap', 'last', 'tail'):
            yield key + ' median ms', lambda r, k=key: 1000 * median(s[k] for s in r['streams'])
        yield 'last max ms', lambda r: 1000 * max(s['last'] for s in r['streams'])
    elif 'waves' in sample:
        mem = 'pss' if 'pss' in sample['idle']['tools'] else 'private_commit'
        fd = 'fds' if 'fds' in sample['idle']['tools'] else 'handles'
        yield 'second wave reused', lambda r: r['waves'][1]['reused']
        yield 'second wave arrival ms', lambda r: 1000 * r['waves'][1]['arrive_s']
        yield 'second wave total ms', lambda r: 1000 * r['waves'][1]['total_s']
        yield 'upstream connections created', lambda r: r['cooldown'][-1]['accepted']
        yield 'upstream still open', lambda r: r['cooldown'][-1]['upstream_open']
        for role in ('proxy', 'tools'):
            yield f'after {role} {fd}', lambda r, k=role: r['cooldown'][-1][k][fd]
            yield f'after {role} {mem} MiB', lambda r, k=role: r['cooldown'][-1][k][mem] / 2**20
        if sample.get('idle_secs'):
            for phase in ('before_idle', 'after_idle'):
                yield phase + ' CPU us/s', lambda r, p=phase: r[p]['cpu_ns'] / 1000 / r[p]['seconds']
                yield phase + ' writes', lambda r, p=phase: r[p]['writes']
                yield phase + ' logical B written', lambda r, p=phase: r[p]['written']
                yield f'{phase} {mem} KiB', lambda r, p=phase: r[p]['end'][mem] / 1024
                for key in (fd, 'threads'):
                    yield f'{phase} {key}', lambda r, p=phase, k=key: r[p]['end'][k]
                if mem == 'pss':
                    for key in ('matched', 'retired', 'added', 'voluntary'):
                        yield f'{phase} {key}', lambda r, p=phase, k=key: r[p][k]
            yield 'after idle upstream open', lambda r: r['after_idle']['upstream_open']
    elif 'cycles' in sample:
        # 独立样本是进程，不把同一个进程里同时起跑的请求当成多轮。另列最慢取消和排空。
        for key in ('retry_s', 'head_s', 'heartbeat_s'):
            yield key[:-2] + ' median ms', lambda r, k=key: 1000 * median(
                v for c in r['cycles'] for v in c[k])
        yield 'disconnect max ms', lambda r: 1000 * max(max(c['disconnect_s']) for c in r['cycles'])
        yield 'drain max ms', lambda r: 1000 * max(c['drain_s'] for c in r['cycles'])
    elif 'verified' in sample:
        mem = 'pss' if 'pss' in sample['idle'] else 'private_commit'
        fd = 'fds' if 'fds' in sample['idle'] else 'handles'
        if 'uploading' in sample:
            yield f'upload {mem} - idle KiB', lambda r: (r['uploading'][mem] - r['idle'][mem]) / 1024
        if 'receiving' in sample:
            for k in ('receiving_early', 'receiving'):
                yield f'{k} {mem} - idle KiB', lambda r, k=k: (r[k][mem] - r['idle'][mem]) / 1024
            yield f'receiving - held {mem} KiB/req', lambda r: (
                r['receiving'][mem] - r['held'][mem]) / (1024 * r['count'])
        yield f'held {mem} - idle KiB', lambda r: (r['held'][mem] - r['idle'][mem]) / 1024
        yield f'held {mem} MiB', lambda r: r['held'][mem] / 2**20
        yield f'settled {mem} MiB', lambda r: r['settled'][mem] / 2**20
        yield f'settled {fd} - idle', lambda r: r['settled'][fd] - r['idle'][fd]
    else:
        yield 'complete/s', lambda r: r['rps']
        for key in ('cpu_us', 'loadgen_cpu_us', 'mock_cpu_us'):
            yield key + '/req', lambda r, k=key: r[k]
        # 代理与 worker 共用一核，两端共用另一核。逐轮合计四方再配对，不把一方少用、
        # 另一方多用的调度开销算成净收益，也不把各自的中位数相加冒充同一次观测。
        yield 'total CPU us/req', lambda r: (r['cpu_us'] + r['loadgen_cpu_us'] + r['mock_cpu_us']
                                            + (r['worker']['cpu_us'] if 'format' in r else 0))
        if 'format' in sample:
            yield 'worker CPU us/req', lambda r: r['worker']['cpu_us']
            yield 'proxy + worker CPU us/req', lambda r: r['cpu_us'] + r['worker']['cpu_us']
            yield 'worker PSS MiB', lambda r: r['worker']['after']['pss'] / 2**20
            yield 'proxy + worker PSS MiB', lambda r: (r['after']['pss'] + r['worker']['after']['pss']) / 2**20
            for key in ('rchar', 'wchar', 'syscr', 'syscw'):
                yield 'worker ' + key + '/req', lambda r, k=key: r['worker']['delta'][k] / r['ok']
        for key in ('p50', 'p95', 'p99', 'p999', 'max'):
            yield key + ' us', lambda r, k=key: r['latency_s'][k] * 1e6
        if sample['rate']:
            yield 'dispatch lag p99 us', lambda r: r['dispatch_lag_s']['p99'] * 1e6
        if sample.get('peaks'):
            for key in ('backlog', 'not_started', 'in_flight'):
                yield 'peak ' + key, lambda r, k=key: r['peaks'][k]
        if sample.get('timeline'):
            # 含未拿到槽的请求。各观察点的最大值不是连续时间内的精确峰值。
            yield 'sampled max backlog', lambda r: max(p['due'] - p['completed'] for p in r['timeline'])
            yield 'sampled max in flight', lambda r: max(p['started'] - p['completed'] for p in r['timeline'])
            yield 'end backlog', lambda r: r['count'] - r['timeline'][-1]['completed']
            yield 'end not started', lambda r: r['count'] - r['timeline'][-1]['started']
            yield 'drain ms', lambda r: 1000 * max(0, r['elapsed_s'] - r['count'] / r['rate'])
        yield 'peak RSS MiB', lambda r: r['peak_rss'] / 2**20
        yield 'after PSS MiB', lambda r: r['after']['pss'] / 2**20
        for key in ('syscw', 'wchar', 'write_bytes'):
            yield key + '/req', lambda r, k=key: r['delta'][k] / r['ok']


def span(values):
    return f'{median(values):.2f} [{min(values):.2f}, {max(values):.2f}]'


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('samples', type=Path)
    p.add_argument('base', type=Path)
    p.add_argument('candidate', type=Path)
    p.add_argument('--rounds', type=int, default=6)
    p.add_argument('--restart-outcomes', action='store_true')
    args = p.parse_args()
    for label, rows in read_pairs(args, restart_outcomes=args.restart_outcomes).items():
        print(*label, 'pairs:', args.rounds)
        if args.restart_outcomes:
            for arm in ('base', 'candidate'):
                measured = [r for r in rows if r['arm'] == arm and r['pair']]
                warm = sum(r['arm'] == arm and not r['pair'] for r in rows)
                failed = sum('failure' in r for r in measured)
                adopted = sum(r['replacement'] == 'watchdog' for r in measured)
                elapsed = span([1000 * r['background']['restart'] for r in measured])
                print(f'{arm}: {failed}/{len(measured)} failed, watchdog took over {adopted}, '
                      f'warm-up failures {warm}; restart ms incl. failures {elapsed}')
            continue
        direct = [r for r in rows if r['arm'] == 'direct']
        if direct and 'streams' in direct[0]:
            for name, get in metrics(direct[0]):
                print(f'direct {name}:', span([get(r) for r in direct]))
        elif direct and 'waves' in direct[0]:
            print('direct second wave total ms:', span([1000 * r['waves'][1]['total_s'] for r in direct]))
        elif direct:
            print('direct/s:', span([r['rps'] for r in direct]), 'direct p99 us:',
                  span([r['latency_s']['p99'] * 1e6 for r in direct]))
        for name, get in metrics(rows[0]):
            a, b = ([get(r) for r in rows if r['arm'] == arm] for arm in ('base', 'candidate'))
            # 两个时点之间进程也可能归还内存。差值为负不代表节省了超过 100%，遇到负数
            # 或基数为零时，整组报告原单位的配对差值，不跳过这样的样本。
            if min(a) > 0 and min(b) >= 0:
                change = span([100 * (y / x - 1) for x, y in zip(a, b)]) + '%'
            else:
                change = span([y - x for x, y in zip(a, b)])
            print(f'{name}: {span(a)} -> {span(b)}; delta {change}')


if __name__ == '__main__':
    main()
