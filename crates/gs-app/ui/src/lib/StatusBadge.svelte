<script lang="ts">
  import type { SessionState, StatusColor } from "./bindings";
  import Loader from "./Loader.svelte";

  let {
    state,
    color,
  }: { state: SessionState; color: StatusColor } = $props();

  const labels: Record<SessionState, string> = {
    idle: "Idle",
    preparing: "Preparing",
    signaling: "Waiting for players",
    connectedViaRelay: "Connected via relay",
    upgradingDirect: "Upgrading path",
    active: "Connected",
    degraded: "Degraded",
    closed: "Stopped",
  };

  // Busy covers the connecting/reconnecting states, which get the loader.
  const busy = $derived(color === "busy");
</script>

<span class="badge {color}">
  {#if busy}
    <Loader />
  {/if}
  {labels[state] ?? state}
</span>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
    border: 1px solid var(--border);
    padding: 0.15rem 0.6rem;
    font-size: 0.85rem;
    white-space: nowrap;
    color: var(--fg);
  }

  /* Connecting / reconnecting is a warning signal, but keeps its text label. */
  .busy {
    color: var(--warn);
  }
</style>
