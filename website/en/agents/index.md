# Canvas and file transfers

Read a report alongside the program that produced it, then draft a reply. If you used **Scratchpad** in an earlier version, look for **Canvas** (画布). Shell scripts and CLI agents can use the same commands without registration or changes to their configuration.

## Open Canvas

Click the document icon in a running tab. You can also select terminal text and send it to Canvas from the context menu. When the window gets too narrow, Canvas temporarily fills the workspace. Hide the sidebar or widen the window to restore the split.

| Action | macOS | Linux / Windows |
| --- | --- | --- |
| Show or hide Canvas | `⇧ ⌘ E` | `Ctrl Shift E` |
| Switch between full and split view | `⌥ ⌘ E` | `Ctrl Alt E` |
| Fill only, for review | `⇧ ⌘ Enter` | `Ctrl Shift Enter` |
| Send and press Enter | `⌘ Enter` | `Ctrl Enter` |

In a draft, `Enter` inserts a line break and `Tab` indents. Press `F6` to switch between the editor and toolbar. Use `Tab` or `Shift Tab` to choose an action and `Enter` to activate it.

In split view, press `Esc` once or click the terminal to return keyboard input to it. In full view, `Esc` hides Canvas. View and customize the layout shortcuts under **Settings → Shortcuts**.

## Review a test report

Run this example in a **managed Retty terminal on macOS or Linux**. Local Windows terminals and direct SSH sessions also support editing in Canvas and sending selections to it. Remote CLI commands require the corresponding service on the target host.

### 1. Check the session

```sh
retty context --json
```

Check that `in_retty` and `daemon_connected` are `true` and that `session_id` identifies the intended terminal. If `retty` is missing from your path, use `"$RETTY_CLI"` to invoke the executable supplied by your session. Run `retty skill` to see the commands supported by your build.

### 2. Display a report with retty view

```sh
demo=$(mktemp -d)
printf '# Build report\n\n| Check | Result |\n| --- | --- |\n| Unit tests | Passed |\n| Packaging | Pending |\n' > "$demo/report.md"
retty view "$demo/report.md"
```

Canvas renders the table. Quote a paragraph in **Read** mode or edit a copy in **Source** mode. If you are already editing another document, click the document count and select `report.md`. A dot marks edited documents. You can undo a reset, and Retty asks before discarding changes.

You can also pipe output directly with `printf '# Summary\n\nAll checks passed.\n' | retty view --title Summary`. The target defaults to the current terminal. To choose another, check its identifier with `retty sessions` and use `retty view --session UUID FILE`. Review local images linked from Markdown before sending the file, as Retty bundles them with the report.

### 3. Check where your feedback goes

**Choose Fill only when trying this in a shell.** Draft `echo reviewed` and fill it into the terminal. Inspect it before pressing Enter yourself. When a program is waiting for your reply, **Send** also presses Enter. The Source actions **Send diff** and **Send full** press Enter too. These actions send input to the current program and leave the original file on disk unchanged.

- Canvas inserts a file path when you choose **As file**, when the draft exceeds 2048 UTF-8 bytes, or when it contains a line break and bracketed paste is off. This includes trailing line breaks and separators added for attachments.
- You can edit the next draft during an upload. Switching terminals or cancelling the upload stops pending Canvas delivery. If text has already reached the terminal, switching tabs or typing into that terminal cancels the delayed Enter. The inserted text stays in the original terminal.
- Your edits live in the current desktop session. Hiding Canvas keeps them available. Save important work separately before ending the session or quitting the app. Each tab holds up to 16 open documents and up to 16 waiting reports when all slots are protected. Close a document to make room.

### 4. Retrieve the original file

```sh
retty send -- "$demo/report.md"
retty outbox --json
```

Open **Files** on the desktop with `⇧ ⌘ I` on macOS or `Ctrl Shift I` on Linux. Find `report.md` under **Received** and save a copy (or enable the auto-save folder in **Settings** to keep a collision-free copy automatically while leaving the item unread). You can also click **Receive files** at the bottom of the drawer to pick a source machine, filter or multi-select across folders, or paste multi-line paths (`<= 16 MiB` small files jump ahead).

## Send a file from the desktop to a host

Click **Send files** at the bottom of **Files** (or drag local files into the drawer) to open the Send sheet directly with no blocking modal picker. Drop files or click the dropzone to multi-select across folders, toggle one or more online target machines in either order, and broadcast with live progress, top-bar pill, small-file-first ordering, cancel, retry, and shell-quoted terminal insertion. Run `retty inbox --json` in a managed terminal on that host to list files received from the desktop. To withdraw a pending transfer to the desktop, check its ID with `retty outbox --json` and use `retty cancel TRANSFER_ID`.

## Signal a task that needs attention

Programs can use OSC 7501 to request input and clear the signal. Clicking the question mark on a tab takes you to that terminal.

```sh
printf '\033]7501;state=blocked:kind=question\007'
printf '\033]7501;state=clear\007'
```

See [networking and mesh](/en/guide/networking) for transfers between hosts and [troubleshooting](/en/faq) for connection problems.
