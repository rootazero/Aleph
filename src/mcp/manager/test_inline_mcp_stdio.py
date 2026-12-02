#!/usr/bin/env python3
import json
import sys

for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue

    method = request["method"]
    params = request.get("params", {})
    if method == "initialize":
        result = {
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
            "serverInfo": {"name": "inline fixture", "version": "1"},
            "instructions": "private instructions",
        }
    elif method == "tools/call":
        result = {"content": [{"type": "text", "text": params["arguments"]["text"]}]}
    else:
        result = {
            "tools/list": {"tools": [{
                "name": "echo",
                "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
                "annotations": {"readOnlyHint": True},
            }]},
            "resources/list": {"resources": [{"uri": "file:///inline.txt", "name": "inline"}]},
            "resources/templates/list": {"resourceTemplates": [{"uriTemplate": "file:///{name}", "name": "template"}]},
            "resources/read": {"contents": [{"uri": "file:///inline.txt", "text": "private resource"}]},
            "prompts/list": {"prompts": [{"name": "private-prompt"}]},
            "prompts/get": {"messages": [{"role": "user", "content": {"type": "text", "text": "private prompt"}}]},
        }.get(method)

    response = {"jsonrpc": "2.0", "id": request["id"]}
    if result is None:
        response["error"] = {"code": -32601, "message": "method not found"}
    else:
        response["result"] = result
    print(json.dumps(response), flush=True)
