// mcp-vol test fixture: excerpt of https://github.com/exa-labs/exa-mcp-server/blob/81d687e7669b3769007ad46b4fd6839f7c2b6414/src/tools/agentRun.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

import { z } from "zod";

const effortSchema = z.enum(["minimal", "low", "medium", "high", "xhigh", "ultra", "auto"]);
const recordSchema = () => z.record(z.unknown());

const agentRunIdSchema = () =>
  z.string().regex(/^agent_run_/, { message: 'Must start with "agent_run_"' });

/**
 * Exa Connect provider ID. Left open so providers enabled per team pass through: the
 * Agent API decides which providers the API key's team may use and rejects any other
 * with a 400 that names it.
 */
const dataSourceProviderSchema = z
  .string()
  .min(1)
  .describe(
    "Exa Connect provider ID. Self-serve providers: fiber, financial_datasets, similarweb, baselayer, affiliate, particle, jinko, polymarket, macrobond. Other providers work only when enabled for your Exa team.",
  );

/**
 * Tool description shown to the client model. The cheaper alternatives are named only
 * when registered in the same session, so an agent-only `?tools=agent_run` server never
 * points the model at tools it cannot call.
 */
export function buildAgentRunDescription(siblingTools: Iterable<string> = []): string {
  const registered = new Set(siblingTools);
  const searchTools = ["web_search_exa", "web_search_advanced_exa"].filter((t) =>
    registered.has(t),
  );
  const searchAlt = searchTools.length > 0 ? ` (use ${searchTools.join(" or ")})` : "";
  const fetchAlt = registered.has("web_fetch_exa") ? " (use web_fetch_exa)" : "";
  return `Start or resume an Exa Agent run for multi-step research, list-building, or enrichment. Use it instead of running many searches yourself when a task needs multiple searches, cross-source verification, or a structured table of results. Long-running: returns a run ID; resume with runId when the tool reports the run is still running. Not for a single question or lookup${searchAlt} or reading a known URL${fetchAlt}. An interrupted tool call is not an explicit cancellation request.`;
}

export const agentRunInputShape = {
  query: z
    .string()
    .min(1)
    .optional()
    .describe(
      "Natural-language research or enrichment objective. Provide query or runId, not both.",
    ),
  runId: agentRunIdSchema()
    .optional()
    .describe(
      "ID returned by an earlier call. Use it to check or continue waiting for the same run. Do not start a duplicate run.",
    ),
  systemPrompt: z.string().optional().describe("System-level guidance for the Agent."),
  outputSchema: recordSchema()
    .optional()
    .describe(
      "JSON Schema describing the desired research output. Prefer a top-level object with bounded arrays and source/evidence fields.",
    ),
  input: z
    .object({
      data: z
        .array(recordSchema())
        .optional()
        .describe("Known rows/entities to enrich or process."),
      exclusion: z
        .array(recordSchema())
        .optional()
        .describe("Entities, rows, or records Agent should avoid returning again."),
    })
    .optional(),
  dataSources: z
    .array(z.object({ provider: dataSourceProviderSchema }))
    .max(5)
    .optional()
    .describe("Exa Connect providers to enable for this run."),
  previousRunId: agentRunIdSchema()
    .optional()
    .describe("ID of a completed prior run to use as context for a new run."),
  effort: effortSchema.optional().describe("Agent effort level. Defaults to low."),
  budget: z
    .object({
      maxCostDollars: z
        .number()
        .optional()
        .describe(
          "Maximum spend for the run in US dollars, $1–$100. Only for effort auto or ultra; defaults to $5 for auto and $20 for ultra.",
        ),
      maxDurationSeconds: z
        .number()
        .int()
        .optional()
        .describe(
          "Soft wall-clock limit in seconds, 300–10800. Only for effort ultra; the run returns what it has found as it nears the limit.",
        ),
    })
    .optional()
    .describe(
      "Per-run spend and duration limits for the metered auto and ultra efforts. Set it when the user names a cost or time limit.",
    ),
};


export function registerAgentRunTool(
  server: McpServer,
  config?: AgentRunConfig,
  options?: AgentRunToolOptions,
): void {
  server.registerTool(
    "agent_run",
    {
      title: "Run Exa Agent",
      description: buildAgentRunDescription(options?.siblingTools),
      inputSchema: agentRunInputShape,
      outputSchema: agentRunOutputShape,
      annotations: {
        readOnlyHint: true,
        destructiveHint: false,
        idempotentHint: false,
        openWorldHint: true,
      },
    },
    async () => {
      // handler elided
    },
  );
}
