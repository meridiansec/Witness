<script lang="ts">
  import Toast from "./Toast.svelte";
  import { dismissInfoToast, infoToasts } from "$lib/infoToast";
</script>

<Toast toasts={$infoToasts} tone="info" bottomPx={118} onDismiss={(id) => dismissInfoToast(id)} />
