# -*- coding: utf-8 -*-
# Extractor: reads Devin sessions.db and dumps subagent chains as JSON.
# Usage:
#   py extractor.py list                     -> sessions that have subagents + agent summaries
#   py extractor.py chain <session> <agent>  -> full message chain of one subagent
import sys, os, json, io, sqlite3, time

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8")

DB = os.path.join(os.environ.get("APPDATA", ""), "devin", "cli", "sessions.db")


def connect():
    return sqlite3.connect("file:%s?mode=ro" % DB.replace("\\", "/"), uri=True, timeout=5)


def parse_msg(raw):
    try:
        return json.loads(raw) if raw else {}
    except Exception:
        return {}


def text_of(content):
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for item in content:
            if isinstance(item, dict) and item.get("type") == "text":
                parts.append(item.get("text", ""))
            elif isinstance(item, str):
                parts.append(item)
        return "\n".join(parts)
    return str(content) if content else ""


def thinking_of(m):
    """Extract reasoning text. Real shape in db: {"thinking": str, "signature": ..., "is_stale": ...}."""
    th = m.get("thinking")
    if isinstance(th, dict):
        return th.get("thinking") or ""
    if isinstance(th, str):
        return th
    return ""


def tool_result_meta(m):
    """Success/kind of a tool result, stored inside chat_message metadata extensions."""
    md = m.get("metadata")
    if not isinstance(md, dict):
        return None, None
    ext = md.get("extensions")
    if not isinstance(ext, dict):
        return None, None
    trm = ext.get("chisel/tool_result_meta")
    if not isinstance(trm, dict):
        return None, None
    return trm.get("success"), trm.get("kind")


def walk_chain(cur, session_id, head_node, max_hops=2000):
    """Walk back from head node to first user message (inclusive). Returns nodes oldest-first."""
    nodes = []
    nid = head_node
    for _ in range(max_hops):
        row = cur.execute(
            "SELECT node_id, parent_node_id, chat_message, created_at FROM message_nodes "
            "WHERE session_id=? AND node_id=?",
            (session_id, nid),
        ).fetchone()
        if not row:
            break
        m = parse_msg(row[2])
        success, kind = tool_result_meta(m)
        nodes.append({
            "node": row[0],
            "parent": row[1],
            "role": m.get("role"),
            "content": text_of(m.get("content")),
            "thinking": thinking_of(m),
            "tool_calls": m.get("tool_calls"),
            "tool_call_id": m.get("tool_call_id"),
            "tool_success": success,
            "tool_kind": kind,
            "ts": row[3],
        })
        if m.get("role") == "user":
            break
        if row[1] is None:
            break
        nid = row[1]
    nodes.reverse()
    return nodes


STALL_AFTER_SEC = 20 * 60


def chain_status(nodes, updated_at):
    """Lifecycle status of a subagent chain: "done" | "running" | "stalled".

    Empirically verified rule: look at the chain tail (nodes[-1], the newest node
    after walk_chain). If it is an assistant message without tool_calls the agent
    has produced its final answer -> "done". Anything else -> structurally "running".
    Structurally running but silent (updated_at older than 20 min) -> "stalled".

    updated_at is unix seconds in subagent_heads (matches time.time());
    millisecond values are normalized defensively.
    """
    tail = nodes[-1] if nodes else None
    if tail and tail.get("role") == "assistant" and not tail.get("tool_calls"):
        return "done"
    try:
        ts = float(updated_at or 0)
    except (TypeError, ValueError):
        ts = 0.0
    if ts > 1e12:
        ts = ts / 1000.0
    if ts and (time.time() - ts) > STALL_AFTER_SEC:
        return "stalled"
    return "running"


def cmd_list():
    db = connect()
    cur = db.cursor()
    rows = cur.execute(
        "SELECT sh.session_id, sh.agent_id, sh.chain_node_id, sh.updated_at, s.title "
        "FROM subagent_heads sh LEFT JOIN sessions s ON s.id = sh.session_id "
        "ORDER BY sh.updated_at DESC"
    ).fetchall()
    out = []
    for session_id, agent_id, head, updated, title in rows:
        nodes = walk_chain(cur, session_id, head, max_hops=400)
        first_prompt = ""
        n_msgs = len(nodes)
        for n in nodes:
            if n["role"] == "user" and n["content"]:
                first_prompt = n["content"][:140]
                break
        out.append({
            "session_id": session_id,
            "session_title": title or session_id,
            "agent_id": agent_id,
            "head": head,
            "updated_at": updated,
            "n_messages": n_msgs,
            "first_prompt": first_prompt,
            "status": chain_status(nodes, updated),
        })
    db.close()
    print(json.dumps({"agents": out}, ensure_ascii=False))


def cmd_chain(session_id, agent_id):
    db = connect()
    cur = db.cursor()
    row = cur.execute(
        "SELECT chain_node_id FROM subagent_heads WHERE session_id=? AND agent_id=?",
        (session_id, agent_id),
    ).fetchone()
    if not row:
        print(json.dumps({"error": "agent not found"}))
        return
    nodes = walk_chain(cur, session_id, row[0])
    db.close()
    print(json.dumps({"messages": nodes}, ensure_ascii=False))


def main():
    if len(sys.argv) >= 2 and sys.argv[1] == "list":
        cmd_list()
        return 0
    if len(sys.argv) >= 4 and sys.argv[1] == "chain":
        cmd_chain(sys.argv[2], sys.argv[3])
        return 0
    print("usage: extractor.py list | chain <session> <agent>", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
