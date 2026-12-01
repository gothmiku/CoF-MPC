<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import type { SessionState, StatusColor } from "./bindings";
  import StatusBadge from "./StatusBadge.svelte";

  // The window is frameless (`decorations: false` in tauri.conf.json), so this
  // bar *is* the window chrome: drag region, status, and the three controls.
  // Closing goes through `close()`, which raises Tauri's CloseRequested event,
  // so the close-to-tray policy in `lib.rs` still decides what happens.
  let {
    state,
    color,
    pathLabel = null,
    pathClass = "",
  }: {
    state: SessionState;
    color: StatusColor;
    pathLabel?: string | null;
    pathClass?: string;
  } = $props();

  let maximized = $state(false);
  let error = $state<string | null>(null);

  onMount(() => {
    const window = getCurrentWindow();
    let disposed = false;

    const sync = () => {
      window
        .isMaximized()
        .then((value) => {
          if (!disposed) maximized = value;
        })
        .catch((problem: unknown) => {
          // The default state (not maximized) is always safe to show.
          if (!disposed) error = String(problem);
        });
    };

    sync();
    // Resizing by any other means (snap, keyboard, OS gesture) updates it too.
    const unlisten = window.onResized(() => sync());

    return () => {
      disposed = true;
      unlisten.then((off) => off()).catch(() => {});
    };
  });

  async function run(action: "minimize" | "toggle" | "close") {
    const window = getCurrentWindow();
    try {
      if (action === "minimize") {
        await window.minimize();
      } else if (action === "toggle") {
        await window.toggleMaximize();
        maximized = await window.isMaximized();
      } else {
        await window.close();
      }
    } catch (problem: unknown) {
      error = String(problem);
    }
  }
</script>

<header class="titlebar" data-tauri-drag-region>
  <span class="mark" data-tauri-drag-region>&gt;</span>
  <span class="app-title" data-tauri-drag-region>CoF-MPC</span>
  <StatusBadge {state} {color} />
  {#if pathLabel}
    <span class="path-badge {pathClass}">{pathLabel}</span>
  {/if}
  <div class="spacer" data-tauri-drag-region></div>
  {#if error}
    <span class="muted small" title={error}>window control unavailable</span>
  {/if}
  <div class="controls">
    <button
      class="ctrl"
      onclick={() => run("minimize")}
      aria-label="Minimize"
      title="Minimize"
    >
      _
    </button>
    <button
      class="ctrl"
      onclick={() => run("toggle")}
      aria-label={maximized ? "Restore" : "Maximize"}
      title={maximized ? "Restore" : "Maximize"}
    >
      {maximized ? "❐" : "□"}
    </button>
    <button class="ctrl close" onclick={() => run("close")} aria-label="Close" title="Close">
      ×
    </button>
  </div>
</header>

<style>
  .titlebar {
    position: relative;
    z-index: 10;
    display: flex;
    align-items: center;
    gap: 0.6rem;
    flex: none;
    height: 2.2rem;
    padding: 0 0 0 1.1rem;
    background: var(--bg-elevated);
    border-bottom: 1px solid var(--border);
    user-select: none;
    font-size: 0.8rem;
  }

  .mark {
    color: var(--fg-dim);
    font-weight: 700;
  }

  .app-title {
    color: var(--fg);
    letter-spacing: 0.02em;
  }

  .spacer {
    flex: 1;
    align-self: stretch;
  }

  .small {
    font-size: 0.7rem;
  }

  /* Chrome, not an action: no [ ] brackets, fills the bar height. */
  .controls {
    display: flex;
    align-self: stretch;
  }

  .ctrl {
    width: 2.8rem;
    height: 100%;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--fg-dim);
    font-family: var(--font-mono);
    line-height: 1;
  }

  .ctrl:hover:not(:disabled) {
    background: var(--border);
    color: var(--fg-bright);
    border: none;
  }

  .ctrl:focus-visible {
    border: none;
    outline: 1px solid var(--fg-bright);
    outline-offset: -2px;
  }

  .close:hover:not(:disabled) {
    background: var(--danger);
    color: var(--bg);
  }

  .path-badge {
    font-size: 0.7rem;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    padding: 0.1rem 0.45rem;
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
</style>
