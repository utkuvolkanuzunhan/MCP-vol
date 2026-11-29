// mcp-vol test fixture: excerpt of https://github.com/modelcontextprotocol/servers/blob/b502fd9fc711de7285977396db3b8a732d1c9f64/src/memory/index.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

// Zod schemas for entities and relations
const EntitySchema = z.object({
  name: z.string().describe("The name of the entity"),
  entityType: z.string().describe("The type of the entity"),
  observations: z
    .array(z.string())
    .describe("An array of observation contents associated with the entity"),
});

const RelationSchema = z.object({
  from: z.string().describe("The name of the entity where the relation starts"),
  to: z.string().describe("The name of the entity where the relation ends"),
  relationType: z.string().describe("The type of the relation"),
});

export const RESOURCE_URI = "memory://knowledge-graph";

export const SEARCH_QUERY_MAX_LENGTH = 2048;

export const SearchNodesQuerySchema = z
  .string()
  .max(SEARCH_QUERY_MAX_LENGTH)
  .describe(
    "The search query to match against entity names, types, and observation content",
  );

// The read tools' optional inputs (#3953). Their descriptions carry the
// guidance on when to use them, so the tool descriptions need not.
const ObservationLimitSchema = z
  .number()
  .int()
  .min(0)
  .optional()
  .describe(
    "Return at most this many observations per entity (the first ones, in the order they were added) and add each entity's total as observationCount. Use 0 for names, types and counts only: a cheap overview of a large graph, after which open_nodes reads the entities you need in full. Omit to return every observation.",
  );

const ReadGraphEntityTypesSchema = z
  .array(z.string())
  .min(1)
  .optional()
  .describe(
    "Return only entities whose entityType is one of these (exact match), and only the relations that touch one of them. Omit to return every entity.",
  );

const SearchNodesLimitSchema = z
  .number()
  .int()
  .min(1)
  .optional()
  .describe(
    "Return at most this many matching entities (the first matches, in stored order), with the relations that touch them. Omit to return every match.",
  );


export function createServer(memoryFilePath: string): McpServer {
  const server = new McpServer({ name: "memory-server", version: SERVER_VERSION });

  server.registerTool(
    "read_graph",
    {
      title: "Read Graph",
      description:
        "Read the entire knowledge graph: every entity with its observations, and every relation. The result grows with the graph, so use this only when you need everything; prefer search_nodes to find entities by keyword and open_nodes to read entities whose names you know.",
      inputSchema: z.object({
        entityTypes: ReadGraphEntityTypesSchema,
        observationLimit: ObservationLimitSchema,
      }),
      outputSchema: z.object({
        entities: z.array(ReadEntitySchema),
        relations: z.array(RelationSchema),
      }),
      annotations: {
        readOnlyHint: true,
        destructiveHint: false,
        idempotentHint: true,
        openWorldHint: false,
      },
    },
    async () => {
      // handler elided
    },
  );

  server.registerTool(
    "search_nodes",
    {
      title: "Search Nodes",
      description:
        "Search the knowledge graph for entities whose name, type or observations contain the query (case-insensitive). Use this when you have a keyword, a topic or part of a name but not the exact entity names. Prefer open_nodes when you already know the exact names, and use read_graph only when you need the whole graph. Returns the matching entities and every relation that touches one of them.",
      inputSchema: z.object({
        query: SearchNodesQuerySchema,
        limit: SearchNodesLimitSchema,
        observationLimit: ObservationLimitSchema,
      }),
      outputSchema: z.object({
        entities: z.array(ReadEntitySchema),
        relations: z.array(RelationSchema),
      }),
      annotations: {
        readOnlyHint: true,
        destructiveHint: false,
        idempotentHint: true,
        openWorldHint: false,
      },
    },
    async () => {
      // handler elided
    },
  );

  return server;
}
