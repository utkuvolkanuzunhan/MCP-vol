// mcp-vol test fixture: excerpt of https://github.com/firecrawl/firecrawl-mcp-server/blob/9883fbde7379/src/server.ts
// (MIT License). Code kept verbatim; unrelated code and handler bodies elided.

export function registerTools(server: FastMCP): void {
  server.addTool({
    name: 'firecrawl_map',
    annotations: {
      title: 'Firecrawl website map',
      readOnlyHint: true, // Discovers and returns indexed URLs; does not modify the target site.
      openWorldHint: true, // Operates against arbitrary user-supplied web domains.
      destructiveHint: false, // Read-only discovery; no deletion or destructive updates.
    },
    description: `
Enumerate URLs indexed under one website through Firecrawl without fetching each page's content. Use this when the request asks for a site's URL inventory, when several relevant pages must be located, or when the desired page URL is unknown. An optional \`search\` term narrows the URL list, while sitemap, subdomain, query-parameter, and result-limit options control coverage.

\`url\` may omit the scheme (\`example.com\`); it is read as https. Returns matching URLs rather than page bodies. Retrieve one page with \`firecrawl_scrape\`; collect content across multiple pages with \`firecrawl_crawl\`. Authenticated responses can include an \`id\` for optional map feedback.
`,
    outputSchema: mapOutputSchema,
    parameters: z.object({
      url: httpUrl(),
      search: z.string().optional(),
      sitemap: z.enum(['include', 'skip', 'only']).optional(),
      includeSubdomains: z.boolean().optional(),
      limit: z.number().optional(),
      ignoreQueryParameters: z.boolean().optional(),
    }),
    execute: async () => {
      // handler elided
    },
  });
}
