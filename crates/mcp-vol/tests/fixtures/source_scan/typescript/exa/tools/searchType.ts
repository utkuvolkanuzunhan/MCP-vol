// mcp-vol test fixture: excerpt of https://github.com/exa-labs/exa-mcp-server/blob/81d687e7669b3769007ad46b4fd6839f7c2b6414/src/tools/searchType.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

export const SEARCH_TYPES = ["auto", "lite", "fast", "instant"] as const;

export type SearchType = (typeof SEARCH_TYPES)[number];

export function parseSearchType(value: string | null | undefined): SearchType | undefined {
  return SEARCH_TYPES.find((type) => type === value);
}
