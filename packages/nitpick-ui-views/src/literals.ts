/**
 * Nitpick integer literals, read and written the way the compiler does.
 *
 * A literal is digits, then an optional base suffix, then an optional type
 * suffix: `97i32`, `0FFhexu8`, `1T01t`, `1A2non`. It always starts with a
 * decimal digit, so a value whose first digit is a letter takes a `0` in
 * front (`0FFhex`, `0T10t`, `0D4n`). `_` separates digits and counts for
 * nothing. The Rust side has the same reader (`nitpick_syntax::int_literal`),
 * and both are held to the same table of values the compiler confirmed.
 */

const TYPE_SUFFIX =
  /(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096)|f(?:32|64|128)|tbb(?:8|16|32|64|128|256)|tfp(?:32|64|128|256)|dim256|char(?:8|16|32))$/;

/** Base suffixes, longest first, so `tri` wins over `t` and `non` over `n`. */
const BASES: readonly (readonly [string, bigint, boolean])[] = [
  ["hex", 16n, false],
  ["bin", 2n, false],
  ["oct", 8n, false],
  ["ter", 3n, true],
  ["tri", 3n, true],
  ["non", 9n, true],
  ["t", 3n, true],
  ["n", 9n, true],
];

const I64_MAX = 9223372036854775807n;

function digitValue(ch: string, radix: bigint, balanced: boolean): bigint | null {
  if (balanced && radix === 3n) {
    return ch === "0" ? 0n : ch === "1" ? 1n : ch === "T" || ch === "t" ? -1n : null;
  }
  if (balanced) {
    if (ch >= "0" && ch <= "4") return BigInt(ch);
    const minus = "abcd".indexOf(ch.toLowerCase());
    return minus < 0 ? null : BigInt(-(minus + 1));
  }
  const value = Number.parseInt(ch, 16);
  return Number.isNaN(value) || BigInt(value) >= radix ? null : BigInt(value);
}

/** The value of an integer literal, or `null` for text the compiler would
 *  not read as one (a bad digit, a trailing `_`, a value past 64 bits). */
export function parseNitpickInt(raw: string): bigint | null {
  const text = raw.trim();
  if (!/^\d\w*$/.test(text)) return null;
  // A suffix never takes the whole literal: `10t` keeps its `1`.
  const typed = TYPE_SUFFIX.exec(text);
  const body = typed && typed.index > 0 ? text.slice(0, typed.index) : text;
  const base = BASES.find(([suffix]) => body.endsWith(suffix) && body.length > suffix.length);
  const [suffix, radix, balanced] = base ?? ["", 10n, false];
  const digits = body.slice(0, body.length - suffix.length);
  if (digits.endsWith("_")) return null;
  let value = 0n;
  for (const ch of digits) {
    if (ch === "_") continue;
    const digit = digitValue(ch, radix, balanced);
    if (digit === null) return null;
    // The compiler checks before it multiplies, and the balanced bases keep
    // a margin of four at each end because their digits can be negative.
    const over = balanced
      ? value > (I64_MAX - 4n) / radix || value < -(I64_MAX - 3n) / radix
      : value > (I64_MAX - digit) / radix;
    if (over) return null;
    value = value * radix + digit;
  }
  return value;
}

/** A rule's number: a literal with an optional minus sign in front. */
export function parseSignedNitpickInt(raw: string): bigint | null {
  const text = raw.trim();
  const negative = text.startsWith("-");
  const value = parseNitpickInt(negative ? text.slice(1) : text);
  return value === null ? null : negative ? -value : value;
}

/** `value` in a balanced base, most significant digit first. */
function balancedDigits(value: bigint, radix: 3n | 9n): string {
  const half = radix / 2n;
  const digits: string[] = [];
  let rest = value;
  do {
    let digit = ((rest % radix) + radix) % radix;
    if (digit > half) digit -= radix;
    rest = (rest - digit) / radix;
    digits.push(digit >= 0n ? digit.toString() : radix === 3n ? "T" : "ABCD"[Number(-digit) - 1]!);
  } while (rest !== 0n);
  return digits.reverse().join("");
}

const leadingZero = (digits: string) => (/^\d/.test(digits) ? digits : `0${digits}`);

export type LiteralBase = "decimal" | "hex" | "binary" | "octal" | "ternary" | "nonary";

/** `value` as a literal of `base` that the compiler reads back as `value`,
 *  or `null` when that base has no such literal. The bases without negative
 *  digits take a minus sign, which is the unary operator and not part of the
 *  literal.
 *
 *  The balanced bases stop four short of the 64-bit ends, so the last few
 *  values have no balanced literal. What is written here is read back
 *  before it is offered, so the converter never shows a literal the
 *  compiler would refuse. */
export function literalIn(value: bigint, base: LiteralBase): string | null {
  const written = writeLiteral(value, base);
  return parseSignedNitpickInt(written) === value ? written : null;
}

function writeLiteral(value: bigint, base: LiteralBase): string {
  if (base === "ternary") return `${leadingZero(balancedDigits(value, 3n))}t`;
  if (base === "nonary") return `${leadingZero(balancedDigits(value, 9n))}n`;
  if (base === "decimal") return value.toString();
  const [radix, suffix] = base === "hex" ? [16, "hex"] : base === "binary" ? [2, "bin"] : [8, "oct"];
  const magnitude = value < 0n ? -value : value;
  const digits = leadingZero(magnitude.toString(radix).toUpperCase());
  return `${value < 0n ? "-" : ""}${digits}${suffix}`;
}

/** What the converter shows where a base has no literal for a value. */
export const NO_LITERAL = "no literal this large";
