---
layout: home

hero:
  name: Retty
  text: Local and remote terminals in one window
  tagline: Reconnect to running sessions. Use Canvas to read reports and draft feedback alongside your terminal.
  image:
    src: /images/canvas-en.png
    alt: A Retty terminal showing test output beside a report table and a feedback draft in Canvas
  actions:
    - theme: brand
      text: Get started
      link: /en/getting-started
    - theme: alt
      text: Try Canvas
      link: /en/agents/

features:
  - title: Resume a session
    details: Retty can install its session service over SSH on supported Linux hosts. Managed tasks keep running when you close the window.
    link: /en/guide/remote-daemon
    linkText: Reconnect to a host
  - title: Find a terminal
    details: Browse terminals by machine and workspace in Overview. Select a question mark on a tab to return to the program waiting for input.
    link: /en/guide/workspace
    linkText: Organize your workspace
  - title: Preview remote services
    details: Click a localhost link in remote output to open it in your browser. Retty sets up the port forward and releases it when idle.
    link: /en/guide/networking
    linkText: Configure forwarding
---

<div class="retty-install-strip">
  <div class="retty-install-label">Install on macOS with Homebrew</div>
  <pre><code>brew install --cask isitlive/tap/retty</code></pre>
  <p><a href="./getting-started">Other installation methods and updates</a> · <a href="https://github.com/isitlive/retty/releases/latest">Download a release</a></p>
</div>

<div class="vp-doc retty-home-guide">

## Read a report beside your terminal

Try this in a managed terminal on macOS or Linux.

```sh
printf '# Build report\n\n8 tests passed.\n' | retty view --title report.md
```

Write feedback below the report. Choose **Fill only** to review it in your terminal. **Send ↵** submits it to the running program. Follow the [Canvas and file transfers guide](/en/agents/) for the full example.

[Design choices](/en/philosophy) · [Terminal features](/en/guide/terminal-protocols) · [Architecture and privacy](/en/architecture) · [FAQ](/en/faq)

</div>
