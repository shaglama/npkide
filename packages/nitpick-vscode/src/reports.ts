// The text of the inspection commands. What the server answers has the types
// of `@nitpick/protocol`, the same ones the workbench reads, so that a name
// the server does not send is an error when the extension is built.
import type {
  BorrowRangesResponse,
  CompilerDiagnostic,
  DocCard,
  FailsafePathsResponse,
  LimitInferenceResponse,
} from "@nitpick/protocol";

/** Writes a place in a file so that the output panel makes it a link. */
export type PlaceOf = (uri: string, line: number) => string;

/** A heading with its count, and the rows or `(none)`. */
function list(title: string, count: number, rows: readonly string[]): string[] {
  return [`${title} (${count}):`, ...(rows.length > 0 ? rows : ["  (none)"])];
}

/** The same for what is only worth a heading when there is some. */
function some(title: string, rows: readonly string[]): string[] {
  return rows.length > 0 ? list(title, rows.length, rows) : [];
}

function findings(
  title: string,
  found: readonly CompilerDiagnostic[],
  at: (line: number) => string,
): string[] {
  return some(title, found.map((d) => `  - ${at(d.range.startLine)} ${d.code}: ${d.message}`));
}

export function failsafeReport(dag: FailsafePathsResponse, name: string, place: PlaceOf): string {
  const missing = new Set(dag.missingArms);
  // A module without `main` leaves its errors to the programs that use it.
  const isModule = !dag.requiredArms.some((arm) => arm.coveredInPick || missing.has(arm.errorId));
  const arms = dag.requiredArms.map((arm) => {
    if (!arm.coveredInPick) return `  - ${arm.errorId}${isModule ? "" : ": MISSING"}`;
    return `  - ${arm.errorId}: handled${arm.exitCode === null ? "" : `, exit ${arm.exitCode}`}`;
  });
  const hazards = dag.deferHazards.map(
    (h) =>
      `  - ${place(h.uri, h.trapLine)} in ${h.fnName}: ${h.trapExpr} — ${h.warning} (defer on line ${h.deferLine})`,
  );
  const witnesses = dag.witnessPaths.flatMap((path) => [
    `  - ${path.errorId}`,
    ...path.hops.map((hop) => `      ${place(hop.uri, hop.line)} in ${hop.fnName}: ${hop.expr}`),
  ]);
  return [
    `=== Nitpick Failsafe Report (${name}) ===`,
    ...list("Reachable errors", arms.length, arms),
    isModule
      ? "This file has no `main`, so it needs no `failsafe`. A program that uses it must name these errors in its own."
      : `Missing failsafe arms (${missing.size}): ${dag.missingArms.join(", ") || "(none)"}`,
    ...(dag.deadArms.length > 0
      ? [`Dead failsafe arms (${dag.deadArms.length}): ${dag.deadArms.join(", ")}`]
      : []),
    ...some("Defer hazards", hazards),
    ...(witnesses.length > 0 ? list("Witness paths", dag.witnessPaths.length, witnesses) : []),
  ].join("\n");
}

export function borrowsReport(model: BorrowRangesResponse, uri: string, place: PlaceOf): string {
  const at = (line: number) => place(uri, line);
  const claims = model.claims.map((claim) => {
    const conflict =
      claim.conflictsWith.length > 0 ? `, conflicts with ${claim.conflictsWith.join(", ")}` : "";
    return `  - ${at(claim.declLine)} ${claim.sigil} ${claim.binding}, held to line ${claim.lexicalEndLine}${conflict}`;
  });
  const bindings = model.bindings.map((binding) =>
    [
      `  - ${binding.name}: ${binding.typeName}`,
      ...(binding.isFixed ? ["fixed"] : []),
      ...(binding.isOwning ? ["owning"] : []),
      ...(binding.initLine === null ? [] : [`declared on line ${binding.initLine}`]),
      ...(binding.movedAtLine === null ? [] : [`moved on line ${binding.movedAtLine}`]),
    ].join(", "),
  );
  return [
    `=== Nitpick Borrows (${model.fnName}) ===`,
    ...list("Borrows", claims.length, claims),
    ...list("Bindings", bindings.length, bindings),
    ...findings("Borrow and escape violations", model.escapeViolations, at),
    ...some(
      "Unpaired wild allocations",
      model.wildUnpairedAllocLines.map((line) => `  - ${at(line)}`),
    ),
    ...findings("wildx violations", model.wildxViolations, at),
  ].join("\n");
}

export function limitsReport(report: LimitInferenceResponse, uri: string, place: PlaceOf): string {
  const at = (line: number) => place(uri, line);
  const rules = report.rules.flatMap((rule) => {
    // A struct field starts as zero, so the rule of one must allow it.
    const zero =
      rule.includesVacantZero === null
        ? "zero not checked"
        : rule.includesVacantZero
          ? "allows zero"
          : "does not allow zero, so not for a struct field";
    return [
      `  - ${rule.ruleName} <${rule.targetType}>: ${rule.intervalSummary}; ${zero}`,
      `      clauses: ${rule.clauses.join(", ")}`,
    ];
  });
  return [
    "=== Nitpick Limit Rules ===",
    ...(rules.length > 0 ? rules : ["  No Rules<T> declarations in this file."]),
    ...findings("Fields that start outside their rule", report.vacantZeroStructViolations, at),
    ...findings("Addresses taken of limited bindings", report.addressTakenViolations, at),
    ...findings("Recursion without a measure", report.unboundedOrMissingDecreases, at),
    ...some(
      "Functions that call each other",
      report.recursiveSccs.map((group) => `  - ${group.join(", ")}`),
    ),
  ].join("\n");
}

export function docReport(card: DocCard): string {
  const from = card.tutorialRelPath ?? card.specRelPath;
  return [
    `=== ${card.title}${from === null ? "" : ` (${from})`} ===`,
    ...(card.decisionIds.length > 0 ? [`Decisions: ${card.decisionIds.join(", ")}`] : []),
    "",
    card.markdownExcerpt,
  ].join("\n");
}
