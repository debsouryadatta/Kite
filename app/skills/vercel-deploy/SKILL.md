---
name: vercel-deploy
description: Deploy a site or app from the job folder with the Vercel CLI - preview first, production only after an explicit yes - and verify the live URL.
---
# Deploy with Vercel

Use when the user wants a site or app online ("put this live", "give me a link"). Deploying
publishes the user's work under their Vercel account, so **never deploy without approval**.

## Check the CLI and login
```sh
command -v vercel || echo "no vercel CLI"
vercel --version
vercel whoami        # prints the account; fails if not logged in
```
- No CLI: ask before installing. Options: `npm i -g vercel` (needs approval: it changes the
  user's global tools) or run it per call with `npx --yes vercel@latest …` from the job
  folder.
- Not logged in: the user must run `vercel login` themselves (it opens the browser). Never
  type credentials, tokens or one-time codes for them, and never read `~/.vercel` or auth
  files.

## Before deploying
1. Build and test locally in the job folder: `npm install && npm run build` (or the
   framework's build). Fix errors before deploying.
2. A plain static site is fine: a folder with `index.html`.
3. Secrets: never put API keys in the code or in `vercel.json`. If the app needs env vars,
   list their names and ask the user to add them (`vercel env add NAME`); don't print values.
   Avoid `vercel env pull` unless asked (it writes secrets to disk).
4. Check what will be uploaded: add a `.vercelignore` for `node_modules`, `.env*`, drafts and
   anything private.

## Ask, then deploy a preview
Ask with `ask_user`: "Deploy a preview of <folder> to Vercel account <whoami>?" Then:
```sh
vercel deploy --yes > deploy-url.txt    # preview; --yes accepts the default project setup
cat deploy-url.txt
```
- The first deploy creates and links a project (`.vercel/project.json` in the folder).
- The URL is printed on stdout; progress and errors go to stderr.
- Preview deployments may sit behind Vercel's login protection for other people. Say so.

## Production (separate yes)
Only when the user asks for it and confirms the exact project:
```sh
vercel deploy --prod --yes
```
Never change domains, project settings, team, or delete deployments or projects.

## Gotchas
- Wrong scope (team vs personal): `vercel whoami` and the prompt output show it. Ask if
  unclear; pass `--scope <team>` only when the user says.
- Monorepos: run from the app's own folder or set the root directory when asked.
- Big uploads usually mean `node_modules` or build output wasn't ignored.
- Build failed on Vercel: `vercel inspect <url> --logs` shows the build log.

## Check before you say done
```sh
curl -sS -o /dev/null -w '%{http_code}\n' "$(cat deploy-url.txt)"
```
- 200 (or 401 for a protected preview) means it is up. Open it with the browser tools if the
  user wants a look, and screenshot the page.
- Report the URL, whether it is preview or production, and the project name.
