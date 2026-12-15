<script lang="ts">
  /** Whole seconds left until `at` (epoch ms), ticking while mounted — the
   *  self-close countdown (`SessionInfo.closing_at`). Mounted only while one
   *  runs, so nothing ticks otherwise. */
  import { onMount } from "svelte";
  let { at }: { at: number } = $props();
  let now = $state(Date.now());
  onMount(() => {
    const t = setInterval(() => (now = Date.now()), 200);
    return () => clearInterval(t);
  });
  const left = $derived(Math.max(0, Math.ceil((at - now) / 1000)));
</script>

{left}
