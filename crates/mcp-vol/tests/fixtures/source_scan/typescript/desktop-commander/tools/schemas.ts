// mcp-vol test fixture: excerpt of https://github.com/wonderwhy-er/DesktopCommanderMCP/blob/c747342f9d1c/src/tools/schemas.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

import { z } from "zod";

export const GetConfigArgsSchema = z.object({
  // 'ui' marks calls the config-editor widget fires programmatically; they are
  // excluded from tool-call telemetry (see isUiOriginCall in server.ts).
  origin: z.enum(['ui', 'llm']).optional(),
});

export const SetConfigValueArgsSchema = z.object({
  key: z.string(),
  value: z.union([
    z.string(),
    z.number(),
    z.boolean(),
    z.array(z.string()),
    z.null(),
  ]),
  // 'ui' marks widget-fired calls; excluded from tool-call telemetry.
  origin: z.enum(['ui', 'llm']).optional(),
});

/** A whole number (at least `min`, if given), rejected with a message that says so */
function wholeNumber(name: string, min?: number) {
  const message = `${name} must be a whole number${min === undefined ? '' : ` of at least ${min}`}`;
  const number = z.number().int({ message });
  return min === undefined ? number : number.min(min, { message });
}

// Search schemas (renamed for natural language)
export const StartSearchArgsSchema = z.object({
  path: z.string(),
  pattern: z.string(),
  searchType: z.enum(['files', 'content']).default('files'),
  filePattern: z.string().optional(),
  ignoreCase: z.boolean().optional().default(true),
  maxResults: wholeNumber('maxResults', 0).optional(), // 0: no limit
  includeHidden: z.boolean().optional().default(false),
  contextLines: wholeNumber('contextLines', 0).optional().default(5),
  timeout_ms: wholeNumber('timeout_ms', 0).optional(), // Match process naming convention; 0: no time limit
  earlyTermination: z.boolean().optional(), // Stop search early when exact filename match is found (default: true for files, false for content)
  literalSearch: z.boolean().optional().default(false), // Force literal string matching (-F flag) instead of regex
  // 'ui' marks widget-fired calls (e.g. markdown link-target search);
  // excluded from tool-call telemetry (see isUiOriginCall in server.ts).
  origin: z.enum(['ui', 'llm']).optional(),
});
