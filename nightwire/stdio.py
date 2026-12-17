"""Minimal stdio MCP transport for single-tool Nightwire helpers."""

import json
import sys


def request(method, params, server, tool, call):
    if method == "initialize":
        version = params.get("protocolVersion")
        if version not in ("2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"):
            version = "2025-11-25"
        return {
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": server, "version": "1.0.0"},
        }
    if method == "ping":
        return {}
    if method == "tools/list":
        return {"tools": [tool]}
    if method == "tools/call" and params.get("name") == tool["name"]:
        text, error = call(params)
        return {"content": [{"type": "text", "text": text}], "isError": error}
    return None


def serve(server, tool, call):
    for line in sys.stdin.buffer:
        try:
            msg = json.loads(line)
            if not isinstance(msg, dict) or "id" not in msg:
                continue
            reply = {"jsonrpc": "2.0", "id": msg["id"]}
            params = msg.get("params", {})
            answer = (
                request(msg.get("method"), params, server, tool, call)
                if isinstance(params, dict)
                else None
            )
            if answer is None:
                reply["error"] = {"code": -32601, "message": "Unsupported request"}
            else:
                reply["result"] = answer
            print(json.dumps(reply), flush=True)
        except (ValueError, RecursionError):
            continue
