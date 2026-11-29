# mcp-vol test fixture: excerpt of https://github.com/modelcontextprotocol/servers/blob/b502fd9fc711de7285977396db3b8a732d1c9f64/src/time/src/mcp_server_time/server.py
# (MIT License). Code kept verbatim; unrelated code and handler bodies elided (`...`).

class TimeTools(str, Enum):
    GET_CURRENT_TIME = "get_current_time"
    CONVERT_TIME = "convert_time"
    GET_TIME_AGO = "get_time_ago"


READ_ONLY = ToolAnnotations(
    read_only_hint=True,
    destructive_hint=False,
    idempotent_hint=True,
    open_world_hint=False,
)


def create_server(local_tz: str) -> MCPServer:
    """The time server, with `local_tz` named in its tools' argument descriptions."""
    time_server = TimeServer()
    # The tools are fixed at startup, so there is no list change to listen
    # for: `subscriptions=False` leaves 2026-07-28's `subscriptions/listen`
    # unserved, and the server does not claim `listChanged` in either era.
    server = MCPServer("mcp-time", version=SERVER_VERSION, subscriptions=False)
    reject_unknown_tools(server)

    @server.tool(
        name=TimeTools.GET_CURRENT_TIME.value,
        description="Get current time in a specific timezone",
        annotations=READ_ONLY,
    )
    def get_current_time(
        timezone: Annotated[
            str,
            Field(
                description=f"IANA timezone name (e.g., 'America/New_York', 'Europe/London'). Optional: defaults to the server's local timezone, '{local_tz}', when omitted."
            ),
        ] = local_tz,
    ) -> TimeResult:
        require("timezone", timezone)
        return time_server.get_current_time(timezone)

    @server.tool(
        name=TimeTools.CONVERT_TIME.value,
        description="Convert time between timezones",
        annotations=READ_ONLY,
    )
    def convert_time(
        # Keyword-only, so the required `time` can keep its place between the
        # two optional timezones and the schema keeps its property order.
        *,
        source_timezone: Annotated[
            str,
            Field(
                description=f"Source IANA timezone name (e.g., 'America/New_York', 'Europe/London'). Optional: defaults to the server's local timezone, '{local_tz}', when omitted."
            ),
        ] = local_tz,
        time: Annotated[
            str, Field(description="Time to convert in 24-hour format (HH:MM)")
        ],
        target_timezone: Annotated[
            str,
            Field(
                description=f"Target IANA timezone name (e.g., 'Asia/Tokyo', 'America/San_Francisco'). Optional: defaults to the server's local timezone, '{local_tz}', when omitted."
            ),
        ] = local_tz,
    ) -> TimeConversionResult:
        require("source_timezone", source_timezone)
        require("target_timezone", target_timezone)
        return time_server.convert_time(source_timezone, time, target_timezone)

    @server.tool(
        name=TimeTools.GET_TIME_AGO.value,
        description=(
            "Get the time a given number of days, hours, minutes and seconds "
            "ago in a specific timezone"
        ),
        annotations=READ_ONLY,
    )
    def get_time_ago(
        timezone: Annotated[
            str,
            Field(
                description=f"IANA timezone name (e.g., 'America/New_York', 'Europe/London'). Optional: defaults to the server's local timezone, '{local_tz}', when omitted."
            ),
        ] = local_tz,
        days_ago: Annotated[
            int, Field(description="Whole days before now", ge=0, strict=True)
        ] = 0,
        hours_ago: Annotated[
            int, Field(description="Whole hours before now", ge=0, strict=True)
        ] = 0,
        minutes_ago: Annotated[
            int, Field(description="Whole minutes before now", ge=0, strict=True)
        ] = 0,
        seconds_ago: Annotated[
            int, Field(description="Whole seconds before now", ge=0, strict=True)
        ] = 0,
    ) -> TimeResult:
        require("timezone", timezone)
        return time_server.get_time_ago(
            timezone, days_ago, hours_ago, minutes_ago, seconds_ago
        )

    return server
