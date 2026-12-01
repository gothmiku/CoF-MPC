<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { commands } from "./lib/bindings";
  import type { EngineSnapshot } from "./lib/bindings";
  import HostPanel from "./lib/HostPanel.svelte";
  import JoinPanel from "./lib/JoinPanel.svelte";
  import SettingsPanel from "./lib/SettingsPanel.svelte";
  import StatusBadge from "./lib/StatusBadge.svelte";
  import Loader from "./lib/Loader.svelte";

  const SNAPSHOT_EVENT = "engine://snapshot";

  let snapshot = $state<EngineSnapshot | null>(null);
  let tab = $state<"host" | "join">("host");
  let insecure = $state(false);
  let transportMode = $state<"iroh" | "devUdp">("iroh");
  let signalConfigured = $state(true);
  let signalSource = $state("");
  let notice = $state<string | null>(null);

  const session = $derived(snapshot?.session ?? "idle");
  const running = $derived(session !== "idle" && session !== "closed");
  const colour = $derived(snapshot?.color ?? "neutral");
  // The tunnel path matters to players: "relay" means the traffic is proxied
  // through a relay server, "direct" means iroh found a NAT-traversing path.
  const pathLabel = $derived(
    snapshot?.path === "direct"
      ? "Direct path"
      : snapshot?.path === "relay"
        ? "Via relay"
        : snapshot?.path === "plainUdp"
          ? "Plain UDP (dev)"
          : null,
  );
  const pathClass = $derived(
    snapshot?.path === "direct" ? "good" : snapshot?.path === "relay" ? "neutral" : "dev",
  );

  onMount(() => {
    let disposed = false;
    commands
      .getSnapshot()
      .then((current) => {
        if (!disposed) apply(current);
      })
      .catch((error: unknown) => {
        notice = String(error);
      });
    commands
      .getConfig()
      .then((config) => {
        if (!disposed) {
          transportMode = config.transport;
          insecure = config.insecureDevTransport;
          signalConfigured = config.signalConfigured;
          signalSource = config.signalSource;
        }
      })
      .catch((error: unknown) => {
        notice = String(error);
      });

    const unlisten = listen<EngineSnapshot>(SNAPSHOT_EVENT, (event) => {
      apply(event.payload);
    });

    return () => {
      disposed = true;
      unlisten.then((off) => off()).catch(() => {});
    };
  });

  function apply(next: EngineSnapshot) {
    snapshot = next;
    insecure = next.insecureDevTransport;
    if (next.error) {
      notice = next.error;
    }
  }

  async function toggleInsecure() {
    const desired = insecure;
    const result = await commands.setInsecureDevTransport(desired);
    if (result.status === "error") {
      notice = result.error;
      insecure = !desired;
      return;
    }
    await refreshConfig();
  }

  async function chooseTransport(mode: "iroh" | "devUdp") {
    const result = await commands.setTransportMode(mode);
    if (result.status === "error") {
      notice = result.error;
      return;
    }
    await refreshConfig();
  }

  async function refreshConfig() {
    const config = await commands.getConfig();
    transportMode = config.transport;
    insecure = config.insecureDevTransport;
    signalConfigured = config.signalConfigured;
    signalSource = config.signalSource;
    snapshot = await commands.getSnapshot();
  }

  async function stop() {
    const result = await commands.stopSession();
    if (result.status === "error") notice = result.error;
  }
</script>

<div class="shell">
  <main>
    <header>
      <div class="row">
        <h1>CoF-MPC</h1>
        <StatusBadge state={session} color={colour} />
        {#if pathLabel}
          <span class="path-badge {pathClass}">{pathLabel}</span>
        {/if}
      </div>
      <div class="row">
        {#if running}
          <button class="danger" onclick={stop}>Stop session</button>
        {:else}
          <label class="toggle">
            Tunnel
            <select
              value={transportMode}
              onchange={(event) => chooseTransport((event.currentTarget as HTMLSelectElement).value as "iroh" | "devUdp")}
            >
              <option value="iroh">iroh (encrypted, works through NAT)</option>
              <option value="devUdp">Plain UDP (dev, LAN only)</option>
            </select>
          </label>
        {/if}
        <label class="toggle">
          <input type="checkbox" bind:checked={insecure} onchange={toggleInsecure} />
          Allow the unauthenticated dev tunnel
        </label>
      </div>
    </header>

    {#if insecure}
      <p class="banner bad">
        Dev mode: the tunnel is unauthenticated and unencrypted. Anyone who can
        reach the tunnel port can inject packets. Use it only with people you
        trust, and only for LAN testing; the iroh tunnel is the default.
      </p>
    {/if}

    {#if snapshot?.warning}
      <p class="banner warning">{snapshot.warning}</p>
    {/if}

    {#if !running && transportMode === "iroh" && !signalConfigured}
      <p class="banner warning">
        Room codes are off because no signal server is configured. Paste the
        host's ticket under Join → Ticket instead, or set a signal server in
        Settings.
      </p>
    {/if}

    {#if notice}
      <p class="banner bad">
        {notice}
        <button class="dismiss" onclick={() => (notice = null)} aria-label="Dismiss">
          ×
        </button>
      </p>
    {/if}

    {#if running}
      {#if snapshot?.host}
        <HostPanel {snapshot} disabled={true} transport={transportMode} />
      {:else if snapshot?.join}
        <JoinPanel {snapshot} disabled={true} transport={transportMode} {session} />
      {:else}
        <section class="card">
          <p class="muted preparing">
            <Loader />
            {session === "preparing" ? "Preparing the tunnel…" : "Starting…"}
          </p>
        </section>
      {/if}
    {:else}
      <nav class="tabs">
        <button class:active={tab === "host"} onclick={() => (tab = "host")}>Host</button>
        <button class:active={tab === "join"} onclick={() => (tab = "join")}>Join</button>
      </nav>

      {#if tab === "host"}
        <HostPanel {snapshot} transport={transportMode} />
      {:else}
        <JoinPanel {snapshot} transport={transportMode} {session} />
      {/if}
    {/if}

    <SettingsPanel />

    <footer class="muted">
      Tunnel RTT measures this launcher's own probe, not the game's latency. The
      game sees 127.0.0.1 on both ends.
      {#if signalConfigured}
        Room codes via the signal server from {signalSource}.
      {/if}
    </footer>
  </main>
</div>

<style>
  /* The bar and the scrolling content are siblings, so the bar's hit-test
     region is exactly where it is painted. A bar that is `sticky` inside the
     scroll container can be dragged only where the two boxes happen to agree. */
  .shell {
    height: 100%;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: var(--bg);
  }

  main {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 0.75rem;
    padding: 0 1.1rem 1rem;
    overflow-y: auto;
    background: var(--bg);
  }

  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 1rem;
    flex-wrap: wrap;
    padding-top: 0.75rem;
  }

  h1::before {
    content: "> ";
    color: var(--fg-dim);
  }

  .path-badge {
    font-size: 0.7rem;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    padding: 0.15rem 0.5rem;
    border: 1px solid var(--border);
    color: var(--fg-dim);
    white-space: nowrap;
  }

  .path-badge.good {
    color: var(--fg-bright);
    border-color: var(--fg-dim);
  }

  .path-badge.dev {
    color: var(--warn);
    border-color: var(--warn);
  }

  /* Bracket the action buttons like [ LABEL ]; tabs and dismiss keep their own. */
  .row > button::before,
  header button.danger::before {
    content: "[ ";
  }

  .row > button::after,
  header button.danger::after {
    content: " ]";
  }

  .toggle {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.8rem;
    color: var(--fg-dim);
    cursor: pointer;
  }

  .toggle select {
    max-width: 22rem;
  }

  .tabs {
    display: flex;
    gap: 0.5rem;
    align-self: flex-start;
  }

  .tabs button {
    border-color: var(--border);
  }

  .tabs button::before {
    content: "[ ";
    color: var(--fg-dim);
  }

  .tabs button::after {
    content: " ]";
    color: var(--fg-dim);
  }

  /* The active tab is marked with a > prompt. */
  .tabs button.active {
    border-color: var(--fg-bright);
    color: var(--fg-bright);
  }

  .tabs button.active::before {
    content: "> ";
    color: var(--fg-bright);
  }

  .banner {
    position: relative;
    padding-right: 2rem;
  }

  .dismiss {
    position: absolute;
    right: 0.3rem;
    top: 0.2rem;
    border: none;
    background: transparent;
    padding: 0 0.4rem;
    font-size: 1rem;
    color: var(--danger);
  }

  .dismiss:hover:not(:disabled) {
    background: transparent;
    color: var(--fg-bright);
  }

  .dismiss:focus-visible {
    border-color: transparent;
    outline: 1px solid var(--fg-bright);
  }

  .preparing {
    display: flex;
    align-items: center;
    gap: 0.5rem;
  }

  footer {
    margin-top: auto;
    padding-top: 0.5rem;
    font-size: 0.75rem;
  }
</style>
