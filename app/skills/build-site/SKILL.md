---
name: build-site
description: Build a small website or web app in the job folder (plain HTML/CSS/JS first, a framework only when needed), check it in a real browser, and hand back how to open or deploy it.
---
# Build a site or app

Use for "make me a landing page", "build a little app that…", "put together a site for…".
The result lives in the job folder. Putting it online is a separate step (`vercel-deploy`)
and always needs the user's yes.

## Find
1. Restate what the user wants in one line: who it's for, the pages or screens, and the one
   thing it must do well.
2. Check the job memory (`.kite/memory.md`) and the user's notes for names, colours, copy or
   an existing brand. Reuse what's there instead of inventing it.
3. If the task names files (a logo, a CSV, a doc), find them first. Anything outside the job
   folder needs the user's approval before you read or copy it.

## Pick the smallest stack that works
- **Default:** one `index.html` with a `style.css` and a `script.js`. No build step, opens by
  double-click, deploys anywhere.
- **More screens or real state:** still plain files, with small modules (`<script type="module">`).
- **A framework** (Vite + React/Svelte) only if the user asks for one or the app clearly needs
  it. Then `npm create vite@latest` inside the job folder, and keep `node_modules` out of the
  artifacts.
- No servers, databases or paid APIs unless the user asked. Data the app needs goes in a JSON
  file next to it.

## Gotchas
- Everything is written inside the job folder. Don't install global tools; use `npx`.
- Never put keys, tokens or the user's personal details into the page source.
- Use relative paths (`./style.css`) so the folder works from disk and when deployed.
- Images: make simple SVGs yourself or use files the user gave you. Don't hotlink random
  images from the web; note any image you'd like the user to replace.
- Fonts: system font stack by default (`-apple-system, system-ui, sans-serif`).
- Accessibility basics: real headings, labels on inputs, alt text, enough contrast, works at
  phone width (no horizontal scroll at 375 px).

## Draft before you build
For anything bigger than one page, write `plan.md` first: pages/screens, sections, the main
interaction, and the colours/fonts. If the request leaves a real choice open (for example
"one page or several?"), ask once with `ask_user` and give two or three options.

## Build
1. Write the files. Keep the markup readable and the copy specific to the user's request:
   no lorem ipsum in the final version.
2. Add a short `README.md`: what it is, how to open it, and what to edit for common changes.

## Check it in a browser
- Serve the folder locally (`python3 -m http.server 8000 --bind 127.0.0.1` inside the job
  folder, in the background) and open `http://127.0.0.1:8000/` with the `kite-browser` tools
  (`browser_navigate` only opens http(s) URLs). Stop the server when you're done.
- Take a `browser_screenshot` and look at it: fix overlaps, cut-off text, broken images and
  anything that doesn't match the plan. Check the phone layout in the CSS (media queries,
  no fixed widths over 375 px), since the browser window can't be resized from here.
- Click through the main interaction once and confirm it works. Check the console for errors
  with `browser_evaluate` only on your own page.
- Close your browser session when you're done (`browser_close_session`).

## Hand it back
- ANSWER: one or two sentences on what you built and how it looks.
- ARTIFACTS: `index.html` (or the built `dist/index.html`), the screenshots, and `README.md`.
- NEXT_ACTIONS: for example "Put it online with Vercel (preview first)", "Swap in your own
  logo", "Add a contact form". Only offer deploying; never deploy without an explicit yes.

## If it goes wrong
- A package won't install: fall back to plain files rather than fighting the toolchain.
- A screenshot shows a layout bug you can't fix in two tries: say so plainly in ANSWER and
  describe what's left.
