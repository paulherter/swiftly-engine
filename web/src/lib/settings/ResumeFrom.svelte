<script lang="ts">
  // From where a title stands in "Weiterschauen". For everybody on this server, so only an administrator sees it.
  import { admin, type ResumeFrom } from '../api/admin';
  import { t } from '../i18n';
  import { toast } from '../parts/toast';
  import { loading, settle, type Load } from '../state/load';
  import Choice from './Choice.svelte';

  let begun = $state.raw<Load<ResumeFrom>>(loading);
  $effect(() => void settle(() => admin.resumeFrom()).then((v) => (begun = v)));
  const WORDS: Record<string, string> = { '30s': t('30 Sekunden'), '60s': t('1 Minute'), '120s': t('2 Minuten') };
  const word = (v: string) => WORDS[v] ?? t('{n} %', { n: parseInt(v, 10) });
  async function choose(from: string) {
    const was = begun;
    if (was.kind !== 'ready') return;
    begun = { kind: 'ready', data: { ...was.data, from } };
    try {
      begun = { kind: 'ready', data: await admin.setResumeFrom(from) };
    } catch {
      begun = was;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<!-- its place is taken at once: nothing moves when the value comes -->
<Choice n="playO" title={t('In Weiterschauen ab')} list={begun.kind === 'ready' ? begun.data.choices.map((v): [string, string] => [v, word(v)]) : []} value={begun.kind === 'ready' ? begun.data.from : ''} disabled={begun.kind !== 'ready'} change={(v) => void choose(v)} />
