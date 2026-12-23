import anyio
import httpx2
from mcp.client.streamable_http import streamable_http_client
from mcp.client.session import ClientSession

URL = "http://127.0.0.1:8790/pans/mcp"


async def main():
    http_client = httpx2.AsyncClient(headers={"Authorization": "Bearer pans-dev-mcp-token"}, timeout=30)
    async with streamable_http_client(URL, http_client=http_client) as (read, write):
        async with ClientSession(read, write) as session:
            init = await session.initialize()
            print("init:", init.server_info.name, init.protocol_version)
            tools = await session.list_tools()
            print("tools:", [t.name for t in tools.tools])
            r = await session.call_tool("workspace_list", {})
            print("workspace_list:", r.content[0].text if r.content else None)
            r = await session.call_tool("workspace_read", {"path": "notes/hello.txt"})
            print("workspace_read:", r.content[0].text[:120])
            r = await session.call_tool(
                "workspace_write",
                {"path": "mcp_client_test.txt", "content": "written via real MCP client\n"},
            )
            print("workspace_write:", r.content[0].text)
            r = await session.call_tool("shell_exec", {"command": "id"})
            print("shell_exec isError:", r.is_error, r.content[0].text)


anyio.run(main)
