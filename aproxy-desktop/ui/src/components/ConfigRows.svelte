<!-- 顺序就是优先级。以草稿对象而非下标标识一行，移动后输入框、焦点和展开状态仍属于原来的条目。 -->
<script lang="ts">
  import type { RowsKey } from '../lib/backend/contract';
  import { argumentFlags, draftRow, marked, PROGRAM_LIMITS, rowError, STAGES, type DraftRow } from '../lib/configRows';
  import { t } from '../lib/i18n';
  import Dropdown from './Dropdown.svelte';
  import Icon from './Icon.svelte';

  let { kind, rows = $bindable(), before }: { kind: RowsKey; rows: DraftRow[]; before: DraftRow[] } = $props();

  function move<T>(list: T[], index: number, direction: number) {
    const [item] = list.splice(index, 1);
    list.splice(index + direction, 0, item);
  }
</script>

{#snippet controls(list: unknown[], i: number)}
  <div class="controls">
    <button class="btn sm icon ghost" disabled={i === 0} aria-label={t('cfg.up')} title={t('cfg.up')} onclick={() => move(list, i, -1)}><Icon name="chevronUp" size={15} /></button>
    <button class="btn sm icon ghost" disabled={i + 1 === list.length} aria-label={t('cfg.down')} title={t('cfg.down')} onclick={() => move(list, i, 1)}><Icon name="chevronDown" size={15} /></button>
    <button class="btn sm icon ghost" aria-label={t('cfg.remove')} title={t('cfg.remove')} onclick={() => list.splice(i, 1)}><Icon name="x" size={14} /></button>
  </div>
{/snippet}

<div class="rows">
  {#each rows as row, i (row)}
    {@const v = row.values}
    {@const flags = argumentFlags(row.args.map((a) => a.flag ? `${a.flag}=${a.value}` : a.value))}
    {@const error = rowError(kind, row, row.from === undefined ? undefined : before[row.from])}
    {@const title = t(kind === 'plugin' ? 'cfg.plugin' : kind === 'format' ? 'cfg.program' : 'cfg.rule', { n: i + 1 })}
    <section class="entry" aria-label={title}>
      <div class="line">
        <strong>{title}</strong>
        {@render controls(rows, i)}
      </div>
      {#if kind === 'retry.rules'}
        <div class="grid">
          <label>{t('cfg.path')}<input class="input mono" spellcheck="false" placeholder={t('cfg.anyPath')} bind:value={v.path} /></label>
          <label>{t('cfg.body')}<input class="input mono" spellcheck="false" placeholder={t('cfg.anyBody')} bind:value={v.body} /></label>
          <label>{t('cfg.status')}<input class="input mono" spellcheck="false" placeholder="400, 404" bind:value={v.status} /></label>
          <label>{t('cfg.attempts')}<input class="input mono" inputmode="numeric" bind:value={v.max_attempts} /></label>
        </div>
      {:else}
        <div class="grid">
          <label>{t('cfg.command')}<input class="input mono" spellcheck="false" placeholder={kind === 'plugin' ? 'aproxy-tui' : 'aproxy-format'} bind:value={v.command} /></label>
          <label>{t('cfg.programName')}<input class="input mono" spellcheck="false" placeholder={kind === 'plugin' ? 'aproxy-tui' : t('cfg.autoName')} bind:value={v.name} /></label>
          {#if kind === 'plugin'}
            <label><code class="mono">timeout_secs</code><input class="input mono" inputmode="numeric" placeholder={t('cfg.defaultValue', { value: 10 })} bind:value={v.timeout_secs} /></label>
          {:else}
          <div class="choice">
            {t('cfg.process')}
            <Dropdown label={t('cfg.process')} bind:value={v.process} options={[{ value: '', label: t('cfg.defaultValue', { value: 'spawn' }) }, { value: 'spawn', label: 'spawn' }, { value: 'persistent', label: 'persistent' }]} />
          </div>
          <div class="choice">
            {t('cfg.required')}
            <Dropdown label={t('cfg.required')} bind:value={v.required} options={[{ value: '', label: t('cfg.defaultValue', { value: t('cfg.yes') }) }, { value: 'true', label: t('cfg.yes') }, { value: 'false', label: t('cfg.no') }]} />
          </div>
          {/if}
        </div>
        {#if kind === 'format'}
        <div class="stages" role="group" aria-label={t('cfg.stages')}>
          <span>{t('cfg.stages')}</span>
          {#each STAGES as stage (stage)}
            <button class="btn sm mono" class:selected={row.stages.includes(stage)} aria-pressed={row.stages.includes(stage)} onclick={() => (row.stages = row.stages.includes(stage) ? row.stages.filter((s) => s !== stage) : [...row.stages, stage])}>{stage}</button>
          {/each}
        </div>
        {/if}
        <!-- 参数是字符串数组，不经过 shell，空格、引号和空参数都有意义。 -->
        {#each row.args as arg, j (arg)}
          <div class="line">
            {#if arg.flag}<code class="mono">{arg.flag}=</code>{/if}
            <input class="input mono" type={arg.hidden || flags[j] !== null ? 'password' : 'text'} autocomplete="off" spellcheck="false" aria-label={t('cfg.arg', { n: j + 1 })} placeholder={arg.hidden ? t('cfg.headers.replace') : t('cfg.arg', { n: j + 1 })} bind:value={arg.value} />
            <div role="group" aria-label={t('cfg.argControls', { n: j + 1 })}>{@render controls(row.args, j)}</div>
          </div>
        {/each}
        {#each row.env as variable, j (variable)}
          <div class="line">
            <input class="input mono" readonly={variable.existing} placeholder={t('cfg.envName')} aria-label={t('cfg.envName')} spellcheck="false" bind:value={variable.name} />
            <input class="input mono" type="password" autocomplete="off" placeholder={variable.existing ? t('cfg.headers.replace') : t('cfg.envValue')} aria-label={t('cfg.envValue')} disabled={variable.existing && marked(variable.name)} bind:value={variable.value} />
            <button class="btn sm icon ghost" aria-label={t('cfg.remove')} disabled={variable.existing && marked(variable.name)} onclick={() => row.env.splice(j, 1)}><Icon name="x" size={14} /></button>
          </div>
        {/each}
        <div class="additions">
          <button class="btn sm" onclick={() => row.args.push({ value: '', hidden: false })}><Icon name="plus" size={13} />{t('cfg.addArg')}</button>
          <button class="btn sm" onclick={() => row.env.push({ name: '', value: '', existing: false })}><Icon name="plus" size={13} />{t('cfg.addEnv')}</button>
        </div>
        {#if kind === 'format'}
        <details>
          <summary>{t('cfg.limits')}</summary>
          <div class="grid">
            {#each Object.entries(PROGRAM_LIMITS) as [key, fallback] (key)}
              <label><code class="mono">{key}</code><input class="input mono" inputmode="numeric" placeholder={t('cfg.defaultValue', { value: fallback })} bind:value={v[key]} /></label>
            {/each}
          </div>
        </details>
        {/if}
      {/if}
      {#if error}<span class="error" role="alert"><Icon name="alert" size={14} />{t(error)}</span>{/if}
    </section>
  {/each}
  {#if !rows.length}<span class="empty">{t(kind === 'plugin' ? 'cfg.noPlugins' : kind === 'format' ? 'cfg.noPrograms' : 'cfg.noRules')}</span>{/if}
  <button class="btn sm" onclick={() => rows.push(draftRow(kind))}><Icon name="plus" size={14} />{t(kind === 'plugin' ? 'cfg.addPlugin' : kind === 'format' ? 'cfg.addProgram' : 'cfg.addRule')}</button>
</div>

<style>
  .rows, .entry, .grid, label, .choice {
    display: grid;
    min-width: 0;
    gap: 10px;
  }
  .rows { width: 100%; grid-template-columns: minmax(0, 1fr); }
  .rows > button { justify-self: start; }
  .entry {
    padding: 10px 14px 14px;
    border-radius: var(--r-md);
    background: var(--card-2-bg);
    grid-template-columns: minmax(0, 1fr);
  }
  .line, .controls, .stages, .additions, .error { display: flex; align-items: center; gap: 7px; }
  .line { justify-content: space-between; }
  .controls { gap: 2px; }
  .grid { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px 14px; align-items: end; }
  label, .choice { gap: 4px; color: var(--text-2); font-size: var(--fs-sm); }
  .choice { justify-items: start; }
  .input { min-width: 0; }
  .stages, .additions { flex-wrap: wrap; }
  .stages, .empty, summary { color: var(--text-2); font-size: var(--fs-sm); }
  .stages .selected { color: var(--lilac-deep); background: var(--lilac-soft); border-color: currentColor; }
  summary { cursor: pointer; font-weight: 550; }
  details .grid { margin-top: 10px; grid-template-columns: repeat(auto-fit, minmax(min(205px, 100%), 1fr)); }
  .error { color: var(--coral-deep); font-size: var(--fs-sm); }
</style>
