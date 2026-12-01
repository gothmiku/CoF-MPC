<script lang="ts">
  import { commands } from "./bindings";
  import type { EngineSnapshot } from "./bindings";
  import PeerList from "./PeerList.svelte";
  import Loader from "./Loader.svelte";
  import { copyText } from "./clipboard";

  let {
    snapshot,
    disabled = false,
    transport = "iroh",
    session = "idle",
  }: {
    snapshot: EngineSnapshot | null;
    disabled?: boolean;
    transport?: "iroh" | "devUdp";
    session?: string;
  } = $props();

  let roomCode = $state("");
  let ticket = $state("");
  let mode = $state<"ticket" | "code">("ticket");
  let listenPort = $state(27016);
  let submitting = $state(false);
  let message = $state<string | null>(null);
  let copied = $state(false);

  const join = $derived(snapshot?.join ?? null);
  // A ticket is the serverless path and only the iroh tunnel has one.
  const iroh = $derived(transport === "iroh");
  const activeMode = $derived(iroh ? mode : "code");

  const canSubmit = $derived(
    activeMode === "ticket" ? ticket.trim().length > 0 : roomCode.trim().length > 0,
  );

  function normalise() {
    roomCode = roomCode.trim().toUpperCase();
    ticket = ticket.trim();
  }

  async function start() {
    normalise();
    submitting = true;
    message = null;
    const result =
      activeMode === "ticket"
        ? await commands.joinTicket({
            ticket,
            listenPort: Number(listenPort),
          })
        : await commands.joinRoom({
            roomCode,
            listenPort: Number(listenPort),
          });
    submitting = false;
    if (result.status === "error") {
      message = result.error;
    }
  }

  async function copyCommand() {
    if (!join?.connectCommand) return;
    copied = await copyText(join.connectCommand);
    if (copied) {
      setTimeout(() => (copied = false), 1500);
    }
  }
</script>

<section class="card">
  <div class="row space">
    <h2>Join a game</h2>
    {#if join?.hostEndpoint}
      <span class="muted mono">{join.hostEndpoint}</span>
    {/if}
  </div>

  {#if !join}
    {#if iroh}
      <nav class="tabs">
        <button class:active={mode === "ticket"} onclick={() => (mode = "ticket")}>Ticket</button>
        <button class:active={mode === "code"} onclick={() => (mode = "code")}>Room code</button>
      </nav>
    {/if}

    {#if activeMode === "ticket"}
      <p class="muted">
        Paste the <code>endpoint…</code> ticket your friend copied. It works
        through any NAT without port forwarding.
      </p>
      <label>
        Ticket
        <textarea
          class="mono ticket-input"
          bind:value={ticket}
          onblur={normalise}
          placeholder="endpoint..."
          spellcheck="false"
          autocomplete="off"
          rows="3"
        ></textarea>
      </label>
    {:else}
      <p class="muted">
        Paste the room code your friend sent you. Resolving it needs the same
        signal server the host uses.
      </p>
      <label>
        Room code
        <input
          class="mono code-input"
          bind:value={roomCode}
          onblur={normalise}
          placeholder="XXXX-XXXX"
          spellcheck="false"
          autocomplete="off"
        />
      </label>
    {/if}

    <label>
      Game connect port (loopback)
      <input type="number" min="0" max="65535" bind:value={listenPort} />
    </label>
    <p class="muted">Port 0 lets the system pick a free port.</p>

    {#if activeMode === "code" && session === "preparing"}
      <p class="muted preparing">
        <Loader />
        Asking the host to let you in. This can take a few seconds; if the host
        is not hosting any more, ask for a fresh room code.
      </p>
    {/if}

    <div class="row">
      <button class="primary" onclick={start} disabled={disabled || submitting || !canSubmit}>
        {submitting ? "Joining…" : "Join"}
      </button>
    </div>
  {:else}
    <div class="code-block">
      <span class="label muted">In the Cry of Fear console, run</span>
      <div class="row">
        <code class="code-small">{join.connectCommand}</code>
        <button onclick={copyCommand}>{copied ? "Copied" : "Copy"}</button>
      </div>
      <p class="muted">
        The tunnel listens on {join.localAddr}. The game must connect to that
        loopback address, not to the host directly.
      </p>
    </div>

    <dl class="facts">
      <div>
        <dt>Tunnel RTT</dt>
        <dd>{join.tunnelRttMs === null ? "measuring…" : `${join.tunnelRttMs} ms`}</dd>
      </div>
      <div>
        <dt>Host endpoint</dt>
        <dd class="mono">{join.hostEndpoint}</dd>
      </div>
    </dl>

    <h3>Peers</h3>
    <PeerList peers={join.peers} />

    <p class="muted stats">
      {join.stats.gameToTunnelPackets} game→tunnel ·
      {join.stats.tunnelToGamePackets} tunnel→game ·
      max {join.stats.maxDatagramSize} B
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

  label {
    display: block;
    position: relative;
    padding-left: 1.2ch;
    font-size: 0.8rem;
    color: var(--fg-dim);
  }

  label > input:not([type="checkbox"]),
  label > textarea {
    display: block;
    margin-top: 0.3rem;
    width: 100%;
  }

  /* Text inputs carry a > prompt on the label's first line. */
  label:has(input:not([type="checkbox"]))::before,
  label:has(textarea)::before {
    content: ">";
    position: absolute;
    left: 0;
    top: 0;
    color: var(--fg-dim);
  }

  .code-input {
    font-size: 1.1rem;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .ticket-input {
    font-size: 0.72rem;
    resize: vertical;
    word-break: break-all;
  }

  .tabs {
    display: inline-flex;
    gap: 0.4rem;
    align-self: flex-start;
  }

  .tabs button {
    padding: 0.3rem 0.7rem;
  }

  .code-block {
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    padding: 0.8rem;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  .label {
    font-size: 0.75rem;
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }

  .code-small {
    font-size: 0.95rem;
    color: var(--fg-bright);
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

  .preparing {
    display: flex;
    align-items: center;
    gap: 0.5rem;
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
