<script lang="ts">
  import type { PeerView } from "./bindings";

  let { peers }: { peers: PeerView[] } = $props();
</script>

{#if peers.length === 0}
  <p class="muted">No peers yet.</p>
{:else}
  <table>
    <thead>
      <tr>
        <th>Peer</th>
        <th>Tunnel RTT</th>
      </tr>
    </thead>
    <tbody>
      {#each peers as peer (peer.peer)}
        <tr>
          <td class="mono">{peer.peer}</td>
          <td>
            {#if peer.rttMs === null || peer.rttMs === undefined}
              <span class="muted">measuring…</span>
            {:else}
              {peer.rttMs} ms
            {/if}
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
{/if}

<style>
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.85rem;
    font-variant-numeric: tabular-nums;
  }

  th {
    text-align: left;
    color: var(--fg-dim);
    font-weight: 700;
    padding: 0.25rem 0.4rem;
    border-bottom: 1px solid var(--border);
  }

  td {
    padding: 0.3rem 0.4rem;
    border-bottom: 1px solid var(--border);
  }

  /* Mark the hovered row with a > prompt and brighten its text. */
  tbody tr td:first-child {
    position: relative;
  }

  tbody tr td:first-child::before {
    content: ">";
    position: absolute;
    left: -0.75rem;
    color: transparent;
  }

  tbody tr:hover td {
    color: var(--fg-bright);
  }

  tbody tr:hover td:first-child::before {
    color: var(--fg-bright);
  }

  th:last-child,
  td:last-child {
    text-align: right;
  }
</style>
