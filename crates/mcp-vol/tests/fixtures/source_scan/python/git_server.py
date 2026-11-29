# mcp-vol test fixture: excerpt of https://github.com/modelcontextprotocol/servers/blob/b502fd9fc711de7285977396db3b8a732d1c9f64/src/git/src/mcp_server_git/server.py
# (MIT License). Code kept verbatim; unrelated code and handler bodies elided (`...`).

class GitTools(str, Enum):
    STATUS = "git_status"
    DIFF_UNSTAGED = "git_diff_unstaged"
    DIFF_STAGED = "git_diff_staged"
    DIFF = "git_diff"
    COMMIT = "git_commit"
    ADD = "git_add"
    RESET = "git_reset"
    LOG = "git_log"
    CREATE_BRANCH = "git_create_branch"
    CHECKOUT = "git_checkout"
    MERGE = "git_merge"
    SHOW = "git_show"

    BRANCH = "git_branch"
    REMOTE = "git_remote"


READ_ONLY = ToolAnnotations(
    read_only_hint=True,
    destructive_hint=False,
    idempotent_hint=True,
    open_world_hint=False,
)


def writes(*, destructive: bool, idempotent: bool) -> ToolAnnotations:
    return ToolAnnotations(
        read_only_hint=False,
        destructive_hint=destructive,
        idempotent_hint=idempotent,
        open_world_hint=False,
    )


TIMESTAMP_FORMATS = (
    "Accepts: ISO 8601 format (e.g., '2024-01-15T14:30:25'), relative dates "
    "(e.g., '2 weeks ago', 'yesterday'), or absolute dates (e.g., '2024-01-15', "
    "'Jan 15 2024')"
)


def create_server(repository: Path | None) -> MCPServer:
    """The git server, confined to `repository` when one is given."""
    ...

    @server.tool(
        name=GitTools.STATUS.value,
        description="Shows the working tree status",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def status(repo_path: str) -> str:
        return f"Repository status:\n{git_status(open_repo(repo_path))}"

    @server.tool(
        name=GitTools.DIFF_UNSTAGED.value,
        description="Shows changes in the working directory that are not yet staged",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def diff_unstaged(
        repo_path: str, context_lines: int = DEFAULT_CONTEXT_LINES
    ) -> str:
        diff = git_diff_unstaged(open_repo(repo_path), context_lines)
        return f"Unstaged changes:\n{diff}"

    @server.tool(
        name=GitTools.DIFF_STAGED.value,
        description="Shows changes that are staged for commit",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def diff_staged(repo_path: str, context_lines: int = DEFAULT_CONTEXT_LINES) -> str:
        diff = git_diff_staged(open_repo(repo_path), context_lines)
        return f"Staged changes:\n{diff}"

    @server.tool(
        name=GitTools.DIFF.value,
        description="Shows differences between branches or commits, or across a revision range (main..feature, main...feature)",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def diff(
        repo_path: str, target: str, context_lines: int = DEFAULT_CONTEXT_LINES
    ) -> str:
        result = git_diff(open_repo(repo_path), target, context_lines)
        return f"Diff with {target}:\n{result}"

    @server.tool(
        name=GitTools.COMMIT.value,
        description="Records changes to the repository",
        annotations=writes(destructive=False, idempotent=False),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def commit(repo_path: str, message: str) -> str:
        return git_commit(open_repo(repo_path), message, allowed_repository=repository)

    @server.tool(
        name=GitTools.ADD.value,
        description="Adds file contents to the staging area",
        annotations=writes(destructive=False, idempotent=True),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def add(repo_path: str, files: Annotated[list[str], Field(min_length=1)]) -> str:
        return git_add(open_repo(repo_path), files)

    @server.tool(
        name=GitTools.RESET.value,
        description="Unstages all staged changes",
        annotations=writes(destructive=True, idempotent=True),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def reset(repo_path: str) -> str:
        return git_reset(open_repo(repo_path))

    @server.tool(
        name=GitTools.LOG.value,
        # #5552: small models read the old one-line description as "a time
        # window is required" and filtered to an empty one. Say the order and
        # that the filters are optional, where the model picks its arguments.
        description=(
            "Shows the commit log, newest commit first. For the latest "
            "commits, pass only repo_path (and optionally max_count). "
            "start_timestamp and end_timestamp are optional filters for a "
            "date range: omit them unless a specific period is asked for, "
            "because a range that holds no commits returns none."
        ),
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def log(
        repo_path: str,
        max_count: Annotated[
            int,
            Field(
                ge=1,
                description="Maximum number of commits to show. Must be at least 1.",
            ),
        ] = 10,
        start_timestamp: Annotated[
            str | None,
            Field(
                description=(
                    "Optional: only show commits at or after this time. "
                    f"Omit for no lower bound. {TIMESTAMP_FORMATS}"
                )
            ),
        ] = None,
        end_timestamp: Annotated[
            str | None,
            Field(
                description=(
                    "Optional: only show commits at or before this time. "
                    f"Omit for no upper bound. {TIMESTAMP_FORMATS}"
                )
            ),
        ] = None,
    ) -> str:
        entries = git_log(
            open_repo(repo_path), max_count, start_timestamp, end_timestamp
        )
        if not entries and (start_timestamp or end_timestamp):
            # #5552: an empty history under a filter reads as "the repository
            # has no commits". Name the filter as the cause and the way out.
            return (
                "Commit history:\n"
                "No commits match the given start_timestamp/end_timestamp. "
                "Omit both to see the latest commits."
            )
        return "Commit history:\n" + "\n".join(entries)

    @server.tool(
        name=GitTools.CREATE_BRANCH.value,
        description="Creates a new branch from an optional base branch or commit",
        annotations=writes(destructive=False, idempotent=False),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def create_branch(
        repo_path: str,
        branch_name: str,
        base_branch: Annotated[
            str | None,
            Field(
                description=(
                    "Branch, tag or commit SHA to create the branch from. "
                    "Defaults to the current branch, or to the current commit "
                    "when HEAD is detached"
                )
            ),
        ] = None,
    ) -> str:
        return git_create_branch(open_repo(repo_path), branch_name, base_branch)

    @server.tool(
        name=GitTools.CHECKOUT.value,
        description="Switches branches",
        annotations=writes(destructive=False, idempotent=False),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def checkout(repo_path: str, branch_name: str) -> str:
        return git_checkout(
            open_repo(repo_path), branch_name, allowed_repository=repository
        )

    @server.tool(
        name=GitTools.MERGE.value,
        description=(
            "Merges a branch into the current branch. Fast-forward only unless "
            "fast_forward_only is false; refuses a dirty working tree, and "
            "aborts a merge that conflicts, leaving the repository unchanged"
        ),
        annotations=writes(destructive=False, idempotent=True),
        structured_output=False,
    )
    @reports_failures
    @writes_objects
    def merge(
        repo_path: str,
        source_branch: Annotated[
            str,
            Field(
                description=("Branch, tag or commit to merge into the current branch")
            ),
        ],
        fast_forward_only: Annotated[
            bool,
            Field(
                description=(
                    "Only fast-forward, failing if the branches have diverged. "
                    "False allows a merge commit"
                )
            ),
        ] = True,
    ) -> str:
        return git_merge(
            open_repo(repo_path),
            source_branch,
            fast_forward_only,
            allowed_repository=repository,
        )

    @server.tool(
        name=GitTools.SHOW.value,
        description="Shows the contents of a commit, or of a file or directory given as <revision>:<path>",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def show(repo_path: str, revision: str) -> str:
        return git_show(open_repo(repo_path), revision)

    @server.tool(
        name=GitTools.BRANCH.value,
        description="List Git branches",
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def branch(
        repo_path: Annotated[str, Field(description="The path to the Git repository.")],
        branch_type: Annotated[
            str,
            Field(
                description="Whether to list local branches ('local'), remote branches ('remote') or all branches('all')."
            ),
        ],
        contains: Annotated[
            str | None,
            Field(
                description="The commit sha that branch should contain. Do not pass anything to this param if no commit sha is specified"
            ),
        ] = None,
        not_contains: Annotated[
            str | None,
            Field(
                description="The commit sha that branch should NOT contain. Do not pass anything to this param if no commit sha is specified"
            ),
        ] = None,
    ) -> str:
        return git_branch(open_repo(repo_path), branch_type, contains, not_contains)

    @server.tool(
        name=GitTools.REMOTE.value,
        description=(
            "Lists the repository's remotes with their fetch and push URLs, "
            "like `git remote -v`. Credentials embedded in a URL's userinfo, "
            "query values or fragment are shown as <redacted>; path segments "
            "are shown as configured"
        ),
        annotations=READ_ONLY,
        structured_output=False,
    )
    @reports_failures
    def remote(
        repo_path: Annotated[str, Field(description="The path to the Git repository.")],
    ) -> str:
        return git_remote(open_repo(repo_path))

    return server
