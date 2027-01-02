#!/usr/bin/env python3
"""Exercise board replies, file notifications and focus in a private Linux desktop."""

import contextlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

# Share the native input driver, PTY checks and RPC framing with the other
# desktop test. The harness below always creates a fresh X server and home.
desktop = runpy.run_path(str(Path(__file__).with_name("test-desktop.py")))
wait_for = desktop["wait_for"]
request = desktop["request"]


def run(tmp):
    build = desktop["desktop_build"]()
    runtime = tmp / "run"
    runtime.mkdir(mode=0o700)
    config = tmp / "config"
    socket = runtime / "retty" / "daemon.sock"
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("RETTY_") and k not in (
               "WAYLAND_DISPLAY", "XDG_CONFIG_HOME", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK")}
    env.update(HOME=str(tmp), SHELL="/bin/sh", XDG_RUNTIME_DIR=str(runtime),
               LP_NUM_THREADS="4", LANGUAGE="en_US", RETTY_CONFIG_DIR=str(config),
               PATH=f"{build}:{env['PATH']}")

    @contextlib.contextmanager
    def process(*args):
        child = subprocess.Popen(args, cwd=tmp, env=env)
        try:
            yield child
        finally:
            child.terminate()
            try:
                child.wait(timeout=6)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()

    def sessions():
        return request(socket, "list")["sessions"]

    with contextlib.ExitStack() as stack:
        stack.enter_context(process(build / "retty-daemon", "--socket", socket))
        wait_for(socket.is_socket, "daemon startup")
        app = stack.enter_context(process(build / "retty"))
        ui = desktop["Desktop"]()
        stack.callback(ui.close)
        first, = wait_for(sessions, "first shell")
        cli = dict(env, RETTY_SOCKET=str(socket), RETTY_SESSION_ID=first["id"],
                   RETTY_HANDLE=first["handle"], RETTY_WORKSPACE_ID=first["workspace_id"])

        def board(*args):
            data = subprocess.check_output(
                [build / "retty-daemon", "board", *args, "--json"], cwd=tmp, env=cli)
            return json.loads(data)

        def snapshot():
            return board("show", "--tail", "12", "--full")

        task = board("task", "Verify the workspace before release")
        assert not task.get("posted_seq") and not snapshot().get("messages")
        board("task", "Check desktop notifications", "--expect-rev", str(task["task"]["rev"]))
        assert first["handle"] == "term01", first
        member = board("status", "--agent", "Review Agent", "--task", "Exercise real desktop input",
                       "--state", "review")
        assert member["handle"] == "reviewagent01", member
        updated, = sessions()
        assert updated["agent_active"] and updated["handle"] == member["handle"], updated
        ui.capture("agent-title")
        board("post", "--to", "human", "--body", "Review the test run", "--ref", "src/board.rs:72")
        board("post", "--to", "all", "--body", "Check the shared file queue")
        board("post", "--to", "all,human", "--body", "All checks ready", "--ref", "#3")
        assert snapshot()["human_unread"] == 2

        # Centers in a 1280 × 800 window with one workspace and one shell.
        # Click the Work Mode board unread badge to enable Board Mode and open the
        # standalone pinned Board Tab directly.
        wait_for(lambda: snapshot()["human_unread"] == 2, "initial human unread")
        ui.capture("board-overview")
        ui.click(244, 22)  # Work Mode board badge -> pinned Board Tab (For me)
        ui.click(85, 104)  # All posts
        ui.capture("board-posts")
        ui.click(85, 140)  # For me (explicit @human mentions only)
        ui.click(455, 74)  # All @me (keeps #5 visible after marking read)
        assert snapshot()["human_unread"] == 2
        ui.capture("board-inbox")
        ui.click(584, 368)  # Mark #5 read manually
        wait_for(lambda: snapshot()["human_unread"] == 1, "mark #5 read")
        ui.click(480, 308)  # Jump from #5 ref to #3 (must NOT auto-ack #3)
        ui.capture("board-jump")
        assert snapshot()["human_unread"] == 1
        ui.click(584, 178)  # Mark #3 read manually
        wait_for(lambda: snapshot()["human_unread"] == 0, "mark #3 read")
        assert [m["seq"] for m in snapshot()["messages"] if m.get("read_by")] == [3, 5]
        ui.click(430, 178)  # Reply to #3
        ui.type_text("review ready")
        board("post", "--to", "human", "--body", "A new post during editing")
        ui.capture("board-drafting")
        ui.click(1080, 753)  # Send
        wait_for(lambda: snapshot()["latest_seq"] == 7, "post a reply")
        sent = snapshot()["messages"][-1]
        assert sent["from"] == "human" and sent["to"] == [member["handle"]], sent
        assert "kind" not in sent and sent["reply_to"] == 3, sent
        assert sent["body"] == "review ready" and snapshot()["human_unread"] == 1
        print("PASS  public inbox, manual receipts, reference and draft during live update")

        # Copy the shared standby prompt, then paste it into an isolated task to
        # verify its actual clipboard payload without invoking an external agent.
        ui.click(85, 294)  # Agent setup
        ui.capture("board-setup")
        ui.click(600, 142)  # Copy standby prompt
        wait_for(ui.clipboard_ready, "standby prompt on clipboard")
        ui.click(85, 220)  # Task
        ui.capture("board-task")
        ui.click(1080, 102)  # Edit or assign
        ui.capture("board-editor")
        ui.click(520, 270)
        ui.keys("Control_L", "a")
        ui.keys("Control_L", "v")
        ui.capture("board-prompt-paste")
        ui.click(1080, 762)  # Save without a recipient
        wait_for(lambda: snapshot()["latest_seq"] == 8, "silent task save")
        silent = snapshot()
        prompt = silent["task"]["body"]
        assert "RETTY_CLI" in prompt and "board wait" in prompt and "paused" in prompt, prompt
        assert len(silent["messages"]) == 5
        ui.click(85, 220)  # Task
        ui.click(1080, 102)  # Edit or assign
        ui.click(520, 270)
        ui.keys("Control_L", "a")
        ui.type_text("check the files")
        ui.capture("board-edit-dispatch")
        ui.click(485, 586)  # The one live agent assignee chip
        ui.capture("board-assignee")
        ui.click(1080, 766)  # Save and assign
        wait_for(lambda: snapshot()["latest_seq"] == 9, "targeted task save")
        assigned = snapshot()
        post = assigned["messages"][-1]
        assert post["seq"] == 9 and post["from"] == "human", post
        assert post["to"] == [member["handle"]] and post["body"] == "check the files", post
        assert post["refs"] == [f'task:r{assigned["task"]["rev"]}']
        assert post["recipient_sessions"][member["handle"]] == first["id"]
        unread_before_quiet_post = assigned["human_unread"]
        board("post", "--body", "A quiet public discussion note")
        wait_for(lambda: snapshot()["latest_seq"] == 10, "quiet public post")
        quiet_post = snapshot()["messages"][-1]
        assert quiet_post["to"] == [] and quiet_post["body"] == "A quiet public discussion note", quiet_post
        assert snapshot()["human_unread"] == unread_before_quiet_post
        ui.capture("board-dispatched")
        ui.keys("Control_L", "Shift_L", "bracketright")  # Return from pinned Board Tab to shell
        print("PASS  standby clipboard, silent task edit and addressed assignment")

        def receive():
            names = ["report.md", "metrics.csv", "data.bin"]
            for name in names:
                (tmp / name).write_bytes(name.encode() * 6)
            batch = json.loads(subprocess.check_output(
                [build / "retty", "send", "--json", "--", *names], env=env, cwd=tmp))
            wait_for(lambda: not request(socket, "outbox", watch=False)["files"], "file ACK")
            receipts = {}
            for item in batch:
                folder = config / "inbox" / item["id"]
                name = item["name"]
                assert (folder / "files" / name).read_bytes() == (tmp / name).read_bytes()
                receipts[name] = folder / "read"
            assert set(receipts) == set(names) and not any(p.exists() for p in receipts.values())
            return receipts

        batch = receive()
        ui.capture("board-horizontal")
        ui.click(286, 22)  # File badge beside the board badge and workspace switch
        ui.capture("board-files")
        assert not any(p.exists() for p in batch.values())
        ui.click(30, 22)
        wait_for(lambda: all(p.exists() for p in batch.values()), "acknowledge visible files on exit")
        print("PASS  horizontal file badge and visible receipts on exit")

        ui.keys("Control_L", "Shift_L", "d")
        wait_for(lambda: len(sessions()) == 2, "split")
        ui.keys("Control_L", "Shift_L", "t")
        wait_for(lambda: len(sessions()) == 3, "new tab")
        desktop["notification_roundtrip"](ui, socket, *(s["id"] for s in sessions()))

        ui.keys("Control_L", "comma")
        ui.capture("board-settings")
        ui.click(1160, 395)  # Vertical
        ui.click(700, 693)
        ui.click(613, 630)  # Chinese
        ui.click(30, 22)
        batch = receive()
        ui.capture("board-vertical")
        ui.click(222, 31)
        ui.keys("Control_L", "Shift_L", "f")
        ui.type_text("metrics")
        ui.capture("board-files-filtered")
        ui.click(1001, 93)
        wait_for(batch["metrics.csv"].exists, "read only matching files")
        ui.click(30, 22)
        ui.capture("board-files-remaining")
        assert [k for k, p in batch.items() if p.exists()] == ["metrics.csv"]
        assert app.poll() is None
        print("PASS  vertical file badge, repeated names and filtered read scope")


if __name__ == "__main__":
    subprocess.run(["xvfb-run", "-a", "-s", "-screen 0 1280x800x24",
                    sys.executable, "-c",
                    'import sys,runpy; runpy.run_path(sys.argv[1], run_name="__xvfb__")',
                    __file__], check=True)
elif __name__ == "__xvfb__":
    with tempfile.TemporaryDirectory(prefix="retty-board-window-", dir="/tmp") as directory:
        run(Path(directory))
