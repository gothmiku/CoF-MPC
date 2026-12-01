<script lang="ts">
  import { commands } from "./bindings";
  import type { EngineSnapshot, GameDetection } from "./bindings";
  import PeerList from "./PeerList.svelte";
  import { copyText } from "./clipboard";

  let {
    snapshot,
    disabled = false,
    transport = "iroh",
  }: {
    snapshot: EngineSnapshot | null;
    disabled?: boolean;
    transport?: "iroh" | "devUdp";
  } = $props();

  let gamePort = $state(27015);
  let tunnelPort = $state(27050);
  let upnp = $state(true);
  let submitting = $state(false);
  let message = $state<string | null>(null);
  let copied = $state<string | null>(null);

  const host = $derived(snapshot?.host ?? null);
  // The iroh tunnel publishes a ticket instead of a room code, and needs no
  // router mapping, so the UPnP controls are hidden for it.
  const iroh = $derived(transport === "iroh");

  const gameLabels: Record<GameDetection, string> = {
    unknown: "Checking for the game server…",
    detected: "Game server detected",
    trafficOnly: "Game traffic seen (A2S probe unanswered)",
    notDetected: "No game server detected on this port",
  };

  async function start() {
    submitting = true;
    message = null;
    const result = await commands.createRoom({
      gamePort: Number(gamePort),
      tunnelPort: Number(tunnelPort),
      upnp: iroh ? false : upnp,
    });
    submitting = false;
    if (result.status === "error") {
      message = result.error;
    }
  }

  async function copy(kind: "ticket" | "code", value: string | null) {
    if (!value) return;
    if (await copyText(value)) {
      copied = kind;
      setTimeout(() => (copied = null), 1500);
    }
  }
</script>

<section class="card">
  <div class="row space">
    <h2>Host a game</h2>
    {#if host?.tunnelEndpoint}
      <span class="muted mono">{host.tunnelEndpoint}</span>
    {/if}
  </div>

  {#if !host}
    <p class="muted">
      Start a Cry of Fear multiplayer server first, then create a room and send
      the code to your friends.
    </p>

    <div class="grid">
      <label>
        Game port
        <input type="number" min="1" max="65535" bind:value={gamePort} />
      </label>
      {#if !iroh}
        <label>
          Tunnel port (UDP)
          <input type="number" min="1" max="65535" bind:value={tunnelPort} />
        </label>
      {/if}
    </div>

    {#if !iroh}
      <label class="check">
        <input type="checkbox" bind:checked={upnp} />
        Ask the router for a port mapping (UPnP)
      </label>
    {/if}

    <div class="row">
      <button class="primary" onclick={start} disabled={disabled || submitting}>
        {submitting ? "Creating…" : "Create room"}
      </button>
    </div>
  {:else}
    {#if host.roomCode}
      <div class="code-block">
        <span class="label muted">Room code — send this to your friend</span>
        <div class="row">
          <code class="code">{host.roomCode}</code>
          <button onclick={() => copy("code", host.roomCode)}>
            {copied === "code" ? "Copied" : "Copy"}
          </button>
        </div>
        <p class="muted">
          They paste it under Join → Room code. Joins are approved
          automatically while this window is hosting.
        </p>
      </div>
    {:else if host.roomState.kind === "failed"}
      <p class="banner bad">No room code: {host.roomState.reason}</p>
    {:else if host.roomState.kind === "registering"}
      <p class="muted">Getting a room code…</p>
    {/if}

    {#if host.ticket}
      <details class="ticket-block">
        <summary class="muted">
          {host.roomCode ? "Or send the long ticket instead" : "Send this ticket to your friend"}
        </summary>
        <div class="row">
          <textarea class="mono ticket" readonly rows="3">{host.ticket}</textarea>
          <button onclick={() => copy("ticket", host.ticket)}>
            {copied === "ticket" ? "Copied" : "Copy"}
          </button>
        </div>
        <p class="muted">
          They paste it under Join → Ticket. Works without any signal server.
        </p>
      </details>
    {:else if host.roomState.kind === "off"}
      <p class="muted">
        No signal server is configured, so there is no room code. Set one in
        Settings, or share a ticket from the command line.
      </p>
    {/if}

    <dl class="facts">
      {#if host.joinsApproved > 0}
        <div>
          <dt>Joins approved</dt>
          <dd>{host.joinsApproved}</dd>
        </div>
      {/if}
      {#if !host.ticket}
        <div>
          <dt>UPnP</dt>
          <dd>
            {#if host.upnp.kind === "mapped"}
              Mapped to {host.upnp.external}{host.upnp.permanent ? " (permanent lease)" : ""}
            {:else if host.upnp.kind === "discovering"}
              Discovering…
            {:else if host.upnp.kind === "disabled"}
              Off
            {:else}
              {host.upnp.reason}
            {/if}
          </dd>
        </div>
      {/if}
      <div>
        <dt>Game</dt>
        <dd>{gameLabels[host.game] ?? host.game}</dd>
      </div>
      {#if !host.ticket}
        <div>
          <dt>LAN address</dt>
          <dd class="mono">{host.lanEndpoint ?? "unknown"}</dd>
        </div>
      {/if}
    </dl>

    <h3>Peers</h3>
    <PeerList peers={host.peers} />

    <p class="muted stats">
      {host.stats.gameToTunnelPackets} game→tunnel ·
      {host.stats.tunnelToGamePackets} tunnel→game ·
      max {host.stats.maxDatagramSize} B ·
      {host.stats.oversizeDropped} oversized
    </p>
  {/if}

  {#if message}
    <p class="banner bad">{message}</p>
  {/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: 0.9rem;
  }

  .space {
    justify-content: space-between;
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: 0.75rem;
  }

  label {
    display: block;
    position: relative;
    padding-left: 1.2ch;
    font-size: 0.8rem;
    color: var(--fg-dim);
  }

  label > input:not([type="checkbox"]) {
    display: block;
    margin-top: 0.3rem;
    width: 100%;
  }

  /* Text inputs carry a > prompt on the label's first line. */
  label:has(input:not([type="checkbox"]))::before {
    content: ">";
    position: absolute;
    left: 0;
    top: 0;
    color: var(--fg-dim);
  }

  label.check {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 0.5rem;
    padding-left: 0;
    font-size: 0.85rem;
    color: var(--fg);
  }

  label.check::before {
    content: none;
  }

  .code-block {
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    padding: 0.8rem;
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }

  .label {
    font-size: 0.75rem;
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }

  .code {
    font-size: 1.35rem;
    letter-spacing: 0.12em;
    color: var(--fg-bright);
  }

  .ticket {
    flex: 1;
    font-size: 0.72rem;
    resize: vertical;
    word-break: break-all;
  }

  .ticket-block {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  .ticket-block summary {
    cursor: pointer;
    font-size: 0.8rem;
  }

  .ticket-block summary:focus-visible {
    outline: none;
    color: var(--fg-bright);
    outline: 1px solid var(--fg-bright);
  }

  .facts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 0.6rem;
    margin: 0;
  }

  dt {
    color: var(--fg-dim);
    font-size: 0.75rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }

  dd {
    margin: 0.15rem 0 0;
    font-size: 0.85rem;
    color: var(--fg-bright);
  }

  h2::before {
    content: "# ";
    color: var(--fg-dim);
  }

  h3 {
    font-size: 0.8rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--fg-dim);
  }

  h3::before {
    content: "## ";
  }

  .stats {
    font-variant-numeric: tabular-nums;
  }

  /* Bracket the buttons like [ LABEL ]. */
  button::before {
    content: "[ ";
  }

  button::after {
    content: " ]";
  }
</style>
