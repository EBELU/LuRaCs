<script lang="ts">
  import { Check, Cpu, Loader2, RefreshCw } from '@lucide/svelte';
  import {
    devices as devicesBridge,
    type DeviceSettingDescriptorDto,
    type DeviceSettingsSnapshotDto,
    type DeviceSettingValueDto,
  } from '$lib/bridge';
  import { appStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    deviceName: string;
  }

  let { deviceName }: Props = $props();

  let snapshot = $state<DeviceSettingsSnapshotDto | null>(null);
  let draftValues = $state<Record<string, DeviceSettingValueDto>>({});
  let loading = $state(false);
  let applyingId = $state<string | null>(null);
  let confirmingActionId = $state<string | null>(null);
  let loadError = $state<string | null>(null);

  async function loadSnapshot(refresh: boolean): Promise<void> {
    loading = true;
    loadError = null;
    try {
      const snap = await devicesBridge.getDeviceSettings(deviceName, refresh);
      snapshot = snap;
      const nextDraft: Record<string, DeviceSettingValueDto> = {};
      for (const desc of snap.schema) {
        const val = snap.values[desc.id] ?? desc.defaultValue;
        nextDraft[desc.id] = JSON.parse(JSON.stringify(val));
      }
      draftValues = nextDraft;
    } catch (err) {
      loadError = typeof err === 'string' ? err : err instanceof Error ? err.message : 'Failed to load device settings';
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void deviceName;
    void loadSnapshot(true);
  });

  const groupedSchema = $derived.by(() => {
    const groups = new Map<string, DeviceSettingDescriptorDto[]>();
    for (const desc of snapshot?.schema ?? []) {
      const key = desc.group || 'General';
      const arr = groups.get(key) ?? [];
      arr.push(desc);
      groups.set(key, arr);
    }
    return Array.from(groups.entries());
  });

  async function applySetting(id: string, explicitVal?: DeviceSettingValueDto): Promise<void> {
    const val = explicitVal ?? draftValues[id];
    if (!val || applyingId) return;
    applyingId = id;
    confirmingActionId = null;
    try {
      await devicesBridge.setDeviceSetting(deviceName, id, val);
      appStore.pushToast(`Sent ${id} to ${deviceName}`, 'success', 'Detector');
      if (id !== 'power_off') {
        setTimeout(() => {
          void loadSnapshot(false);
        }, 250);
      }
    } catch (err) {
      appStore.pushToast(
        typeof err === 'string' ? err : err instanceof Error ? err.message : `Failed to apply ${id}`,
        'error',
        'Detector',
      );
    } finally {
      applyingId = null;
    }
  }
</script>

<div class="space-y-4">
  <div class="flex items-center justify-between gap-2 px-1">
    <div class="flex items-center gap-2">
      <Cpu class="h-4 w-4 text-[var(--accent)]" />
      <div>
        <h2 class="text-sm font-semibold text-[var(--text)]">{deviceName}</h2>
        {#if snapshot?.model}
          <p class="text-[11px] text-[var(--text-muted)]">{snapshot.model}</p>
        {/if}
      </div>
    </div>
    <button
      type="button"
      disabled={loading}
      onclick={() => loadSnapshot(true)}
      class="flex min-h-[34px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-xs font-medium text-[var(--text)] disabled:opacity-50"
    >
      <RefreshCw class="h-3.5 w-3.5 {loading ? 'animate-spin' : ''}" />
      <span>Refresh</span>
    </button>
  </div>

  {#if snapshot?.lastFeedback}
    <div
      class="rounded-xl border px-3 py-2 text-xs {snapshot.lastFeedback.ok
        ? 'border-[var(--success)]/40 bg-[var(--success)]/10 text-[var(--success)]'
        : 'border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)]'}"
    >
      {snapshot.lastFeedback.ok
        ? `Last update (${snapshot.lastFeedback.id}): applied`
        : `Last update (${snapshot.lastFeedback.id}): ${snapshot.lastFeedback.error ?? 'failed'}`}
    </div>
  {/if}

  {#if loadError}
    <div class="rounded-2xl border border-[var(--error)]/40 bg-[var(--error)]/10 p-4 text-xs text-[var(--error)]">
      {loadError}
    </div>
  {:else if loading && !snapshot}
    <div class="flex items-center justify-center py-8 text-xs text-[var(--text-muted)]">
      <Loader2 class="mr-2 h-4 w-4 animate-spin text-[var(--accent)]" />
      Reading device settings…
    </div>
  {:else if groupedSchema.length === 0}
    <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4 text-xs text-[var(--text-muted)]">
      This detector does not expose configurable hardware settings.
    </div>
  {:else}
    {#each groupedSchema as [groupName, descriptors] (groupName)}
      <section class="space-y-2.5 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
        <h3 class="text-xs font-semibold uppercase tracking-wide text-[var(--text-muted)]">{groupName}</h3>
        <div class="space-y-3">
          {#each descriptors as desc (desc.id)}
            {@const current = draftValues[desc.id] ?? desc.defaultValue}
            <div class="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
              <div class="flex items-center justify-between gap-2">
                <span class="text-xs font-medium text-[var(--text)]">{desc.label}</span>
                {#if desc.kind.kind === 'action'}
                  {#if desc.id === 'power_off'}
                    {#if confirmingActionId === desc.id}
                      <div class="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={applyingId === desc.id}
                          onclick={() => applySetting(desc.id, { type: 'action' })}
                          class="flex min-h-[30px] items-center gap-1 rounded-lg bg-[var(--error)]/15 px-2.5 text-[11px] font-semibold text-[var(--error)] disabled:opacity-40"
                        >
                          <span>{applyingId === desc.id ? 'Sending…' : 'Confirm Power Off'}</span>
                        </button>
                        <button
                          type="button"
                          onclick={() => {
                            confirmingActionId = null;
                          }}
                          class="flex min-h-[30px] items-center rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[11px] font-medium text-[var(--text-muted)]"
                        >
                          <span>Cancel</span>
                        </button>
                      </div>
                    {:else}
                      <button
                        type="button"
                        disabled={applyingId === desc.id}
                        onclick={() => {
                          confirmingActionId = desc.id;
                        }}
                        class="flex min-h-[30px] items-center gap-1 rounded-lg bg-[var(--error)]/15 px-2.5 text-[11px] font-semibold text-[var(--error)] disabled:opacity-40"
                      >
                        <span>Power Off</span>
                      </button>
                    {/if}
                  {:else}
                    <button
                      type="button"
                      disabled={applyingId === desc.id}
                      aria-label={applyingId === desc.id ? `Sending ${desc.label}` : `Trigger ${desc.label}`}
                      onclick={() => applySetting(desc.id, { type: 'action' })}
                      class="flex min-h-[30px] items-center gap-1 rounded-lg bg-[var(--accent)]/15 px-2.5 text-[11px] font-semibold text-[var(--accent)] disabled:opacity-40"
                    >
                      <span>{applyingId === desc.id ? 'Sending…' : 'Trigger'}</span>
                    </button>
                  {/if}
                {:else}
                  <button
                    type="button"
                    disabled={applyingId === desc.id}
                    aria-label={applyingId === desc.id ? `Sending ${desc.label}` : `Apply ${desc.label}`}
                    onclick={() => applySetting(desc.id)}
                    class="flex min-h-[30px] items-center gap-1 rounded-lg bg-[var(--accent)]/15 px-2.5 text-[11px] font-semibold text-[var(--accent)] disabled:opacity-40"
                  >
                    <Check class="h-3 w-3" aria-hidden="true" />
                    <span>{applyingId === desc.id ? 'Sending…' : 'Apply'}</span>
                  </button>
                {/if}
              </div>

              {#if desc.kind.kind === 'bool' && current.type === 'bool'}
                <label class="flex items-center justify-between text-xs text-[var(--text-muted)]">
                  <span>{current.value ? 'Enabled' : 'Disabled'}</span>
                  <input
                    type="checkbox"
                    checked={current.value}
                    onchange={(e) => {
                      draftValues = {
                        ...draftValues,
                        [desc.id]: { type: 'bool', value: (e.currentTarget as HTMLInputElement).checked },
                      };
                    }}
                    class="h-4 w-4 accent-[var(--accent)]"
                  />
                </label>
              {:else if desc.kind.kind === 'float' && current.type === 'float'}
                <NumericStepper
                  value={current.value}
                  min={desc.kind.min}
                  max={desc.kind.max}
                  step={desc.kind.step > 0 ? desc.kind.step : 0.1}
                  unit={desc.kind.unit}
                  onchange={(v) => {
                    draftValues = { ...draftValues, [desc.id]: { type: 'float', value: v } };
                  }}
                />
              {:else if desc.kind.kind === 'int' && current.type === 'int'}
                <NumericStepper
                  value={current.value}
                  min={desc.kind.min}
                  max={desc.kind.max}
                  step={1}
                  precision={0}
                  unit={desc.kind.unit}
                  onchange={(v) => {
                    draftValues = { ...draftValues, [desc.id]: { type: 'int', value: Math.round(v) } };
                  }}
                />
              {:else if desc.kind.kind === 'choice' && current.type === 'choice'}
                <div class="flex flex-wrap gap-1.5">
                  {#each desc.kind.options as opt (opt)}
                    <button
                      type="button"
                      onclick={() => {
                        draftValues = { ...draftValues, [desc.id]: { type: 'choice', value: opt } };
                      }}
                      class="min-h-[32px] rounded-lg border px-2.5 text-xs font-medium {current.value === opt
                        ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
                        : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text-muted)]'}"
                    >
                      {opt}
                    </button>
                  {/each}
                </div>
              {:else if desc.kind.kind === 'calibrationPoly' && current.type === 'calibrationPoly'}
                <div class="grid grid-cols-2 gap-2">
                  <!-- Rust CalibrationPoly stores descending [a_degree, ..., a_1, a_0]; render a_0..a_degree -->
                  {#each Array.from({ length: desc.kind.degree + 1 }, (_, power) => power) as power (power)}
                    {@const coeffIdx = desc.kind.degree - power}
                    <label class="space-y-1 text-[11px] text-[var(--text-muted)]">
                      <span>a<sub>{power}</sub></span>
                      <input
                        type="number"
                        step="any"
                        value={current.value[coeffIdx] ?? 0}
                        oninput={(e) => {
                          const v = Number((e.currentTarget as HTMLInputElement).value);
                          const needed = desc.kind.kind === 'calibrationPoly' ? desc.kind.degree + 1 : coeffIdx + 1;
                          const next = [...current.value];
                          while (next.length < needed) next.push(0);
                          next[coeffIdx] = Number.isFinite(v) ? v : 0;
                          draftValues = {
                            ...draftValues,
                            [desc.id]: { type: 'calibrationPoly', value: next },
                          };
                        }}
                        class="num-mono min-h-[34px] w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
                      />
                    </label>
                  {/each}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      </section>
    {/each}
  {/if}
</div>
