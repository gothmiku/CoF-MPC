<script lang="ts">
  import { onMount } from "svelte";
  import { commands } from "./bindings";
  import type { TelemetryView, UpdateView_Serialize } from "./bindings";

  let telemetry = $state<TelemetryView | null>(null);
  let update = $state<UpdateView_Serialize | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);

  onMount(() => {
    // `getTelemetry` is infallible on the Rust side, so it returns the view
    // directly rather than a Result envelope.
    commands
      .getTelemetry()
      .then((view) => (telemetry = view))
      .catch((problem: unknown) => (error = String(problem)));
  });

  async function toggleTelemetry(event: Event) {
    if (!telemetry) return;
    const wanted = (event.currentTarget as HTMLInputElement).checked;
    const result = await commands.setTelemetry(wanted);
    if (result.status === "error") {
      error = result.error;
      // Reflect the stored state, which did not change.
      return;
    }
    telemetry = result.data;
  }

  async function checkForUpdates() {
    busy = true;
    error = null;
    const result = await commands.checkForUpdate();
    busy = false;
    if (result.status === "error") {
      error = result.error;
      return;
    }
    update = result.data;
  }

  async function installUpdate() {
    busy = true;
    error = null;
    const result = await commands.installUpdate();
    busy = false;
    if (result.status === "error") error = result.error;
  }

  // Why the install button is disabled, phrased for the user.
  const installHint = $derived(
    update && !update.canInstall ? update.detail : null,
  );
</script>

<section class="card settings">
  <h2>Settings and updates</h2>

  <div class="row">
    <label class="toggle">
      <input
        type="checkbox"
        checked={telemetry?.enabled ?? false}
        disabled={!telemetry}
        onchange={toggleTelemetry}
      />
      Send anonymous session summaries
    </label>
    <span class="muted small">
      {#if telemetry?.enabled && telemetry.collectorConfigured}
        On: this build reports session outcomes when they end.
      {:else if telemetry?.enabled}
        On, but this build has no collector configured, so nothing is sent.
      {:else}
        Off (default). No identifiers, no addresses, no game data.
      {/if}
    </span>
  </div>

  <div class="row">
    <button onclick={checkForUpdates} disabled={busy}>
      {busy ? "Working…" : "Check for updates"}
    </button>
    {#if update}
      <span class="muted small">
        {#if update.availableVersion}
          Version {update.availableVersion} is available (you have {update.currentVersion}).
        {:else}
          {update.detail ?? "Up to date."}
        {/if}
      </span>
      {#if update.availableVersion}
        <button class="primary" onclick={installUpdate} disabled={busy || !update.canInstall}>
          Download and install
        </button>
      {/if}
    {/if}
  </div>

  {#if installHint}
    <p class="muted small">{installHint}</p>
  {/if}

  {#if update?.notes}
    <pre class="notes">{update.notes}</pre>
  {/if}

  {#if error}
    <p class="banner bad small">{error}</p>
  {/if}
</section>

<style>
  .settings {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 0.75rem;
    flex-wrap: wrap;
  }

  .toggle {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    color: var(--fg);
    cursor: pointer;
  }

  .small {
    font-size: 0.75rem;
  }

  h2::before {
    content: "# ";
    color: var(--fg-dim);
  }

  .notes {
    white-space: pre-wrap;
    font-size: 0.75rem;
    margin: 0;
    max-height: 8rem;
    overflow-y: auto;
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    padding: 0.5rem;
    color: var(--fg);
  }

  /* Bracket the buttons like [ LABEL ]. */
  button::before {
    content: "[ ";
  }

  button::after {
    content: " ]";
  }
</style>
