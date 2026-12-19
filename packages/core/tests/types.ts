// Compile-time check of the published typings (`pnpm typecheck`); never executed.
import { decode, encode, inspect, patch, trim, verify, type InspectAtResult, type InspectSummary } from "@domcast/core";
import { opt, type OptimizeStats } from "@domcast/core/opt";

declare const bytes: Uint8Array;

export async function typed(): Promise<number> {
  const { doc, assets, flags } = await decode(bytes);
  const again: Uint8Array = await encode(doc, assets, { flags });
  const summary: InspectSummary = await inspect(again);
  const at: InspectAtResult = await inspect(bytes, { at: 1500, selector: "main", depth: 3 });
  const { bytes: patched, report } = await patch(bytes, [{ op: "redact", match: "preset:pii" }]);
  const trimmed = await trim(patched, { start: 0, end: summary.duration_ms / 2 });
  const stats: OptimizeStats = (await opt(trimmed.bytes, { webp: false })).report;
  const ok: boolean = (await verify(bytes)).ok;
  // @ts-expect-error unknown patch op
  await patch(bytes, [{ op: "explode" }]);
  return at.t_ms + report.total_matches + stats.assets_after + Number(ok) + doc.events.length;
}
