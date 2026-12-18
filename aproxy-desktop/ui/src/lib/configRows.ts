/** 有序表的表单草稿。保留每行原来的位置和显示值，只把用户动过的列交回 Rust。
 * 即使换了顺序，也不需要把投影中的掩码、环境变量或隐藏参数当成配置写回。 */
import type { Cell, ConfigField, Edit, RowPatch, RowsKey } from './backend/contract';
import type { MessageKey } from './i18n';

export const STAGES = ['request', 'retry', 'decide', 'response', 'stream', 'heartbeat', 'notify'];
export const PROGRAM_LIMITS = {
  pool_max: 4, worker_idle_secs: 300, timeout_secs: 30,
  decide_timeout_secs: 2, breaker_failures: 5, breaker_cooldown_secs: 30,
};
export const marked = (s: string) => s.includes('***') || s.includes('<secret>') || s.includes('<secret ');
export const isUint = (s: string) => /^\d+$/.test(s) && Number.isSafeInteger(Number(s));
export const validPluginName = (s: string) => /^[a-z0-9][a-z0-9_-]{0,31}$/.test(s) && !/^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/.test(s);

/** 新填的参数也按 Rust 的 SECRET_ARG_FLAGS 遮住。null 是普通参数，空串是独立的密钥操作数，
 * 非空的旗标名表示 --key=value。扫描时不把操作数本身当成下一个旗标。 */
export function argumentFlags(args: string[]): (string | null)[] {
  let operand = false;
  return args.map((arg) => {
    if (operand) {
      operand = false;
      return '';
    }
    const flag = /^--(?:api[-_]?key|key|token|secret|password)(?==|$)/i.exec(arg)?.[0];
    if (!flag) return null;
    operand = arg === flag;
    return operand ? null : flag;
  });
}

export function plain(c: Cell | undefined): string {
  if (c?.kind === 'text') return c.text;
  if (c?.kind === 'integer') return c.decimal;
  return '';
}

export interface DraftRow {
  from?: number;
  values: Record<string, string>;
  stages: string[];
  args: { from?: number; value: string; hidden: boolean; flag?: string }[];
  env: { name: string; value: string; existing: boolean }[];
}

/** 不把省略的可选项补成硬编码的默认值。空 status 数组不匹配任何状态，和省略条件不同。 */
export function draftRow(key: RowsKey, item?: Cell, from?: number): DraftRow {
  const get = (name: string) => item?.kind === 'map' ? item.entries.find((e) => e.name === name)?.value : undefined;
  const list = (name: string) => {
    const c = get(name);
    return c?.kind === 'list' ? c.items : [];
  };
  const values: Record<string, string> = {};
  const names = key === 'retry.rules' ? ['path', 'body', 'max_attempts']
    : key === 'plugin' ? ['command', 'name', 'timeout_secs']
    : ['command', 'name', 'process', ...Object.keys(PROGRAM_LIMITS)];
  for (const name of names) values[name] = plain(get(name));
  if (key === 'retry.rules') {
    values.status = get('status') ? list('status').map(plain).join(', ') || '[]' : '';
    if (!item) values.max_attempts = '0';
  } else if (key === 'format') {
    const required = get('required');
    values.required = required?.kind === 'bool' ? String(required.value) : '';
  }
  const env = get('env');
  return {
    from, values,
    stages: list('stages').map(plain),
    args: list('args').map((arg, i) => ({
      from: i, value: plain(arg), hidden: arg.kind === 'secret', flag: arg.kind === 'secret' ? arg.flag : undefined,
    })),
    env: env?.kind === 'map' ? env.entries.map(({ name }) => ({ name, value: '', existing: true })) : [],
  };
}

export function readRows(key: RowsKey, field?: ConfigField): DraftRow[] {
  return field?.value.kind === 'list' ? field.value.items.map((item, i) => draftRow(key, item, i)) : [];
}

/** 正则表达式由 Rust 编译，这里只检查输入格式，不用 JS 正则替代 Rust 的语义。 */
export function rowError(key: RowsKey, row: DraftRow, before?: DraftRow): MessageKey | undefined {
  const v = row.values;
  if (Object.entries(v).some(([name, value]) => value !== before?.values[name] && marked(value))) return 'cfg.err.marked';
  if (key === 'retry.rules') {
    if (!isUint(v.max_attempts) || Number(v.max_attempts) > 4294967295) return 'cfg.err.attempts';
    if (v.status.trim() && v.status.trim() !== '[]' && !/^[1-5]\d\d(?:\s*,\s*[1-5]\d\d)*$/.test(v.status.trim())) return 'cfg.err.status';
    return;
  }
  if (!v.command.trim()) return 'cfg.err.command';
  if (key === 'format' && !row.stages.length) return 'cfg.err.stages';
  if (key === 'plugin') {
    if (!validPluginName(v.name)) return 'cfg.err.pluginName';
    if (v.timeout_secs && (!isUint(v.timeout_secs) || Number(v.timeout_secs) < 1)) return 'cfg.err.pluginTimeout';
  }
  if (Object.keys(PROGRAM_LIMITS).some((k) => v[k] && v[k] !== before?.values[k] && !isUint(v[k]))) return 'cfg.err.int';
  if (row.args.some((a) => marked(a.value) && (a.from === undefined || a.value !== before?.args[a.from].value))) return 'cfg.err.marked';
  const flags = argumentFlags(row.args.map((a) => a.flag ? `${a.flag}=${a.value}` : a.value));
  if (row.args.some((a, i) => a.hidden && flags[i] === null)) return 'cfg.err.operand';
  const names = new Set<string>();
  for (const e of row.env) {
    if (e.existing && marked(e.name)) continue;
    if (!e.name || names.has(e.name)) return 'cfg.err.env';
    if ((!e.existing && marked(e.name)) || marked(e.value)) return 'cfg.err.marked';
    names.add(e.name);
  }
}

function patch(row: DraftRow, before?: DraftRow): RowPatch {
  const fields: RowPatch['fields'] = {};
  for (const [name, value] of Object.entries(row.values)) {
    if (value === (before?.values[name] ?? '')) continue;
    if (!value || (name === 'status' && !value.trim())) fields[name] = null;
    else if (name === 'status') fields.status = value.trim() === '[]' ? [] : value.split(',').map(Number);
    else if (name === 'required') fields.required = value === 'true';
    else if (name === 'max_attempts' || name in PROGRAM_LIMITS) fields[name] = Number(value);
    else fields[name] = value;
  }
  if (row.stages.join() !== (before?.stages.join() ?? '')) fields.stages = [...row.stages];
  const args = row.args.map((a) => {
    if (a.from !== undefined && a.value === before?.args[a.from].value) return { keep: a.from };
    return a.flag ? `${a.flag}=${a.value}` : a.value;
  });
  if (args.length !== (before?.args.length ?? 0) || args.some((a, i) => typeof a === 'string' || a.keep !== i)) fields.args = args;
  // 名字可能是任意字符串，包括 __proto__。Map 和 fromEntries 都把它当数据，不做属性赋值。
  const env = new Map<string, string | null>();
  const kept = new Set(row.env.map((e) => e.name));
  for (const e of before?.env ?? []) if (!kept.has(e.name)) env.set(e.name, null);
  for (const e of row.env) if (!e.existing || e.value) env.set(e.name, e.value);
  if (env.size) fields.env = Object.fromEntries(env);
  return { from: row.from, fields };
}

export function rowsEdit(key: RowsKey, field: ConfigField, rows: DraftRow[], before: DraftRow[]): Edit | null {
  const changes = rows.map((r) => patch(r, r.from === undefined ? undefined : before[r.from]));
  if (changes.length === before.length && changes.every((r, i) => r.from === i && !Object.keys(r.fields).length)) return null;
  return field.revision ? { op: 'rows', key, revision: field.revision, rows: changes } : null;
}
