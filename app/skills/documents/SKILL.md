---
name: documents
description: Make PDF, Word (docx), Excel (xlsx), PowerPoint (pptx) and HTML files in the job folder with tools that are actually on this Mac, checking what exists first and falling back cleanly.
---
# Documents

Use when the result should be a file: a report, a one-pager, a table, a deck, a web page.
Write every output into the job folder (your working directory, `$PWD`). Name files plainly
(`Trip budget.xlsx`).

## Step 1: check what you have
```sh
command -v pandoc soffice textutil cupsfilter qlmanage
ls "/Applications/Google Chrome.app" "/Applications/Keynote.app" 2>/dev/null
python3 -c "import importlib.util as u; print({m: bool(u.find_spec(m)) for m in ['docx','openpyxl','pptx','reportlab']})"
```
If Codex lists its own `documents`, `pdf`, `spreadsheets` or `presentations` skills, read and
prefer them; they bring better templates. This page is the fallback that always works.

Python libraries missing? Install them into the job folder only (never system-wide), and say
so in your status line:
```sh
python3 -m venv "$PWD/.venv" && "$PWD/.venv/bin/pip" install -q python-docx openpyxl python-pptx
```
No network or install fails: use the fallbacks below.

## Write the content first
Draft the text as Markdown or HTML in the job folder (`draft.md` / `draft.html`). Get the
words right before formatting. Keep facts sourced; don't invent numbers.

## PDF
1. Best: HTML with print CSS, then headless Chrome with a throwaway profile:
   ```sh
   "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new --disable-gpu \
     --no-pdf-header-footer --user-data-dir="$PWD/.chrome" \
     --print-to-pdf="$PWD/Report.pdf" "file://$PWD/draft.html"
   rm -rf "$PWD/.chrome"
   ```
   Use `@page { size: A4; margin: 18mm }` and `break-before: page` for page breaks.
2. `pandoc draft.md -o Report.pdf` if pandoc and a PDF engine exist.
3. Plain text only: `cupsfilter notes.txt > Notes.pdf` (cupsfilter can't render HTML).

## Word (.docx)
1. `python-docx` for real styles, tables and headers.
2. Fallback: `textutil -convert docx draft.html -output "Report.docx"` keeps headings, bold,
   lists, tables and links from simple HTML. Also `-convert rtf` / `odt`.
3. `pandoc draft.md -o Report.docx` when pandoc exists.

## Excel (.xlsx)
1. `openpyxl` for formulas, widths, number formats and several sheets.
2. Fallback: write a CSV, then the helper next to this file (one sheet, numbers stay numbers):
   `python3 -I <this skill's folder>/csv_to_xlsx.py data.csv "Budget.xlsx" "Budget"`
3. Totals: compute them in code and also write formulas when openpyxl is available.

## PowerPoint (.pptx)
1. `python-pptx`: title slide, one idea per slide, at most ~6 short bullets, speaker notes for
   detail. Keep text inside the placeholders.
2. Fallback: an HTML deck (one `<section>` per 16:9 slide, `break-after: page`) printed to PDF
   with Chrome as above. Tell the user it's a PDF deck, not .pptx.

## HTML
Write a single self-contained file (inline CSS, no remote scripts), readable on a phone and in
print. Good for anything the user will open in a browser.

## Gotchas
- `textutil` and `cupsfilter` read local files only; never point them at URLs.
- Fonts: stick to system fonts (`-apple-system`, Helvetica, Georgia) so output matches.
- Images: copy them into the job folder and reference them by relative path.
- Don't overwrite an existing file outside the job folder; that needs approval.

## Check before you say done
- `file "$PWD/Report.docx"` shows the right type.
- Make a preview and look at it: `mkdir -p .preview && qlmanage -t -s 900 -o .preview Report.pdf`,
  then view the PNG. Fix overflowing text, empty pages or broken tables.
- `textutil -convert txt -stdout Report.docx | head` confirms the words landed.
- List the files under ARTIFACTS.
