"""Exercise the checked AV prompt and the current command's rendered result."""

import json
import re


def _rendered(mcp):
    return mcp.call("autoui_snapshot", mode="rendered")


def _find_prompt_input_vnode(mcp):
    match = re.search(
        r'input #(vnode_\d+) \{\s+placeholder: "Enter a command"',
        _rendered(mcp),
    )
    return match[1] if match else None


def _button(mcp, label):
    match = re.search(r'button #(vnode_\d+) "' + re.escape(label) + '"', _rendered(mcp))
    return match[1] if match else None


def _block_state(mcp):
    # Only the latest command is active. A previous success cannot satisfy
    # the next submission's oracle.
    tree = _rendered(mcp)
    headers = list(re.finditer(
        r'text #vnode_\d+ "[^\n]*"\s+text #vnode_\d+ "(?:Running|Success|Failed|Cancelled|StreamError)"',
        tree,
    ))
    return tree[headers[-1].start():] if headers else ""


def _has_block_with_status(mcp, status_kind):
    return bool(re.search(r'text #vnode_\d+ "' + status_kind + '"', _block_state(mcp)))


def _submit_command(mcp, cmd_text):
    assert mcp.wait_until(lambda c: _button(c, "Run"), timeout=6, interval=0.1)
    vnode = _find_prompt_input_vnode(mcp)
    assert vnode, _rendered(mcp)
    mcp.call("autoui_type", text=cmd_text, element_id=vnode, clear_first=True)
    assert mcp.wait_until(
        lambda c: 'value: ' + json.dumps(cmd_text, ensure_ascii=False) in _rendered(c),
        timeout=4, interval=0.1,
    ), _rendered(mcp)
    # Never re-submit a possibly non-idempotent command on a slow frame.
    mcp.call("autoui_action", element_id=_button(mcp, "Run"), action="press")
    assert mcp.wait_until(
        lambda c: 'value: ""' in _rendered(c) and cmd_text in _block_state(c),
        timeout=5, interval=0.1,
    ), _rendered(mcp)


def test_run_echo_reaches_success(mcp):
    _submit_command(mcp, "echo M1_bridge_smoke")
    assert mcp.wait_until(lambda c: _has_block_with_status(c, "Success"), timeout=15)
    block = _block_state(mcp)
    assert re.search(r'text #vnode_\d+ "M1_bridge_smoke\s*"', block), block
    assert "av · exit 0 ·" in block, block


def test_failed_command_reaches_failed(mcp):
    _submit_command(mcp, "nonexistent_command_xyz_m1")
    assert mcp.wait_until(lambda c: _has_block_with_status(c, "Failed"), timeout=15)
    block = _block_state(mcp)
    assert "command not found: nonexistent_command_xyz_m1" in block, block
    assert "av · exit -1 ·" in block, block
