<!-- Four small squares that light up in sequence. Pure CSS, no state or timers. -->
<span class="loader" role="img" aria-label="loading">
  <span class="sq"></span>
  <span class="sq"></span>
  <span class="sq"></span>
  <span class="sq"></span>
</span>

<style>
  .loader {
    display: inline-flex;
    gap: 4px;
    vertical-align: middle;
  }

  .sq {
    width: 8px;
    height: 8px;
    background: currentColor;
    opacity: 0.2;
    animation: loader-pulse 1.2s steps(1, end) infinite;
  }

  .sq:nth-child(1) {
    animation-delay: 0s;
  }

  .sq:nth-child(2) {
    animation-delay: 0.3s;
  }

  .sq:nth-child(3) {
    animation-delay: 0.6s;
  }

  .sq:nth-child(4) {
    animation-delay: 0.9s;
  }

  @keyframes loader-pulse {
    0% {
      opacity: 1;
    }
    25% {
      opacity: 0.2;
    }
    100% {
      opacity: 0.2;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .sq {
      animation: none;
      opacity: 0.6;
    }
  }
</style>
