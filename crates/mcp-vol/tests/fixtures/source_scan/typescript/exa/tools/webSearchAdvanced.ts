// mcp-vol test fixture: excerpt of https://github.com/exa-labs/exa-mcp-server/blob/81d687e7669b3769007ad46b4fd6839f7c2b6414/src/tools/webSearchAdvanced.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

import { z } from "zod";
import {
  lenientString,
  lenientOptionalNumber,
  lenientOptionalPositiveNumber,
  lenientOptionalBoolean,
} from "./validation.js";
import { SEARCH_TYPES } from "./searchType.js";

export function registerWebSearchAdvancedTool(
  server: McpServer,
  config?: { exaApiKey?: string; userProvidedApiKey?: boolean; dynamicHighlights?: boolean },
): void {
  server.tool(
    "web_search_advanced_exa",
    `Advanced web search with full control over filters, domains, dates, and content options.

Best for: When you need specific filters like date ranges, domain restrictions, or category filters.
Not recommended for: Simple searches - use web_search_exa instead.
Returns: Search results with page text, highlights, summaries or subpage content. Page text is the full page by default. When highlights or summaries are enabled, page text is omitted unless textMaxCharacters is set.`,
    {
      query: lenientString().describe("Search query - can be a question, statement, or keywords"),
      numResults: lenientOptionalNumber().describe("Number of results (1-100, default: 10)"),
      type: z
        .enum(SEARCH_TYPES)
        .optional()
        .describe(
          "Search type. 'auto' is the default and recommended type. It returns high-quality results and supports every parameter. 'lite' is the low-cost, low-latency type and serves cached content. It supports only query, numResults, category, includeDomains, excludeDomains, startPublishedDate, endPublishedDate, userLocation, moderation, textMaxCharacters and the highlights parameters. 'instant' and 'fast' are legacy types. Use 'lite' instead of 'instant'. Use 'lite' instead of 'fast', or 'auto' when the search needs a parameter 'lite' does not support.",
        ),

      category: z
        .enum([
          "company",
          "publication",
          "news",
          "pdf",
          "github",
          "personal site",
          "people",
          "financial report",
        ])
        .optional()
        .describe("Filter results to a specific category"),

      includeDomains: z
        .array(z.string())
        .optional()
        .describe("Only include results from these domains (e.g., ['arxiv.org', 'github.com'])"),
      excludeDomains: z.array(z.string()).optional().describe("Exclude results from these domains"),

      startPublishedDate: z
        .string()
        .optional()
        .describe("Only include results published after this date (ISO 8601: YYYY-MM-DD)"),
      endPublishedDate: z
        .string()
        .optional()
        .describe("Only include results published before this date (ISO 8601: YYYY-MM-DD)"),
      startCrawlDate: z
        .string()
        .optional()
        .describe("Only include results crawled after this date (ISO 8601: YYYY-MM-DD)"),
      endCrawlDate: z
        .string()
        .optional()
        .describe("Only include results crawled before this date (ISO 8601: YYYY-MM-DD)"),

      includeText: z
        .array(z.string())
        .optional()
        .describe("Only include results containing ALL of these text strings"),
      excludeText: z
        .array(z.string())
        .optional()
        .describe("Exclude results containing ANY of these text strings"),

      userLocation: z
        .string()
        .optional()
        .describe("ISO country code for geo-targeted results (e.g., 'US', 'GB', 'DE')"),

      moderation: lenientOptionalBoolean().describe("Filter out unsafe/inappropriate content"),

      additionalQueries: z
        .array(z.string())
        .optional()
        .describe("Additional query variations to expand search coverage"),

      textMaxCharacters: lenientOptionalPositiveNumber().describe(
        "Max characters of page text per result. Set it to get page text alongside highlights or summaries.",
      ),
      contextMaxCharacters: lenientOptionalPositiveNumber().describe(
        "Max characters for context string (not included by default)",
      ),

      enableSummary: lenientOptionalBoolean().describe("Enable summary generation for results"),
      summaryQuery: z.string().optional().describe("Focus query for summary generation"),

      enableHighlights: lenientOptionalBoolean().describe("Enable highlights extraction"),
      highlightsMaxCharacters: lenientOptionalNumber().describe(
        config?.dynamicHighlights
          ? "Not supported on this server: it uses dynamic highlights (beta), which share one budget across all results. Leave unset."
          : "Maximum total characters across all highlights per URL. Preferred over highlightsNumSentences.",
      ),
      highlightsNumSentences: lenientOptionalNumber().describe(
        "Deprecated. Use highlightsMaxCharacters instead.",
      ),
      highlightsPerUrl: lenientOptionalNumber().describe(
        "Deprecated and ignored. Use highlightsMaxCharacters instead.",
      ),
      highlightsQuery: z.string().optional().describe("Query for highlight relevance"),

      maxAgeHours: lenientOptionalNumber().describe(
        "Maximum age of cached content in hours. 0 = return live content, fetched within the last 60 seconds, omit = use cached content with fresh fetch fallback",
      ),
      livecrawlTimeout: lenientOptionalNumber().describe(
        "Timeout in milliseconds for fetching fresh content when maxAgeHours triggers a live fetch",
      ),

      subpages: lenientOptionalNumber().describe(
        "Number of subpages to crawl from each result (1-10)",
      ),
      subpageTarget: z
        .array(z.string())
        .optional()
        .describe("Keywords to target when selecting subpages"),
    },
    {
      readOnlyHint: true,
      destructiveHint: false,
      openWorldHint: true,
      idempotentHint: true,
    },
    async () => {
      // handler elided
    },
  );
}
