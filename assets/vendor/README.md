These files are bundled into the executable; previewing files makes no CDN requests.

- highlight.js 11.11.1 common browser build and PowerShell grammar.
- Upstream: https://github.com/highlightjs/highlight.js/tree/11.11.1
- Distribution: https://www.npmjs.com/package/@highlightjs/cdn-assets/v/11.11.1
- License: BSD-3-Clause, retained in `highlight.LICENSE` and copied into portable packages.

- Mermaid 12.4.1 browser UMD build (`mermaid.min.js`), loaded offline inside an isolated sandbox only when a Markdown document contains `mermaid` fenced code blocks.
- Upstream: https://github.com/mermaid-js/mermaid/tree/v12.4.1
- Distribution: https://www.npmjs.com/package/mermaid/v/12.4.1
- License: MIT, retained in `mermaid.LICENSE` and copied into portable packages.

- KaTeX 0.19.1 browser UMD build (`katex.min.js`), loaded offline inside an isolated sandbox (MathML output, `trust: false`) only when a Markdown document contains LaTeX math.
- Upstream: https://github.com/KaTeX/KaTeX/tree/v0.19.1
- Distribution: https://www.npmjs.com/package/katex/v/0.19.1
- License: MIT, retained in `katex.LICENSE` and copied into portable packages.
