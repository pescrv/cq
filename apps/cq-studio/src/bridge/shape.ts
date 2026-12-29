/**
 * Top-level check of a JSON-RPC result, so that a server answering something else fails at
 * the call instead of later in a view. A trailing `?` allows the field to be absent or null.
 */

type Kind = "string" | "number" | "boolean" | "object" | "array";

export type Shape = Readonly<Record<string, Kind | `${Kind}?`>>;

function kindOf(value: unknown): string {
  if (value === null) return "null";
  return Array.isArray(value) ? "array" : typeof value;
}

export function expectShape<T>(method: string, shape: Shape, result: unknown): T {
  if (kindOf(result) !== "object") {
    throw new Error(`Unexpected ${method} result: ${kindOf(result)} instead of an object`);
  }
  for (const [field, spec] of Object.entries(shape)) {
    const value = (result as Record<string, unknown>)[field];
    const optional = spec.endsWith("?");
    if (optional && (value === undefined || value === null)) continue;
    const kind = optional ? spec.slice(0, -1) : spec;
    if (kindOf(value) !== kind) {
      throw new Error(`Unexpected ${method} result: ${field} is ${kindOf(value)}, not ${kind}`);
    }
  }
  return result as T;
}
