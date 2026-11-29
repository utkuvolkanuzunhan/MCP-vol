# syntax=docker/dockerfile:1
FROM rust:1.86-slim-bookworm AS builder

WORKDIR /src
COPY Cargo.toml ./
COPY crates ./crates
COPY README.md ./

RUN cargo build --release --bin mcp-vol --features https \
    && strip /src/target/release/mcp-vol

FROM gcr.io/distroless/cc-debian12:nonroot

LABEL org.opencontainers.image.source="https://github.com/utkuvolkanuzunhan/MCP-vol"
LABEL org.opencontainers.image.description="Zero-LLM deterministic MCP tool linter, RFC 6902 auto-fixer, collision analyzer & BM25 eval MCP server"
LABEL org.opencontainers.image.licenses="MIT OR Apache-2.0"
LABEL io.modelcontextprotocol.server.name="io.github.utkuvolkanuzunhan/mcp-vol"

COPY --from=builder /src/target/release/mcp-vol /usr/local/bin/mcp-vol

ENTRYPOINT ["/usr/local/bin/mcp-vol"]
CMD ["mcp"]
