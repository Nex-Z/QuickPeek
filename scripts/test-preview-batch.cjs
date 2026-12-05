// Focused end-to-end WebView2 checks for offline Mermaid, LaTeX, and TAR/TAR.GZ/TGZ archive previews.
const { connect } = require('./test-reader.cjs');
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const assert = require('node:assert/strict');

const exe = path.resolve(process.argv[2] || 'target/debug/quickpeek.exe');
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'QuickPeek-batch-test-'));
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

function closeChild(child) {
  try {
    execFileSync(
      'powershell',
      [
        '-NoProfile',
        '-Command',
        `$p=Get-Process -Id ${child.pid} -ErrorAction SilentlyContinue; if($p){[void]$p.CloseMainWindow(); if(-not $p.WaitForExit(3000)){Stop-Process -Id ${child.pid} -Force -ErrorAction SilentlyContinue}}`,
      ],
      { windowsHide: true, stdio: 'ignore' }
    );
  } catch {}
}

async function openReader(file, port, profileName) {
  const child = spawn(exe, ['--classic', path.resolve(file)], {
    windowsHide: true,
    stdio: 'ignore',
    env: {
      ...process.env,
      WEBVIEW2_USER_DATA_FOLDER: path.join(temp, profileName),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    },
  });
  const client = await connect(port);
  return { child, client };
}

async function waitReady(client, attempts = 120) {
  for (let i = 0; i < attempts; i++) {
    if (await client.evaluate("document.getElementById('content')?.dataset.ready === 'true'")) {
      return;
    }
    await pause(100);
  }
  throw new Error('Reader did not become ready in time');
}

async function waitEnhanced(client, attempts = 150) {
  for (let i = 0; i < attempts; i++) {
    if (await client.evaluate("document.getElementById('content')?.dataset.enhanced === 'true'")) {
      return;
    }
    await pause(100);
  }
  throw new Error('Markdown async enhancement did not finish in time');
}

async function testMermaidAndLatex(port) {
  const mdPath = path.join(temp, 'diagrams-and-math.md');
  const wideChain = Array.from({ length: 14 }, (_, i) => `N${i}[阶段${i + 1}：宽图横向滚动检查]`).join(' --> ');
  const md = [
    '# Mermaid 与 LaTeX 综合预览测试',
    '',
    '行内公式：$E = mc^2$，带下标：$a_1 + b_2 = c_3$，邻词：$n$th 与 $x$s。',
    '',
    'It costs $5 and uses `$foo` in code, and **bold** $10.',
    '',
    '链接：[link](https://example.test/$build$/notes "title $t$") 与 <https://example.test/$auto$/path>。',
    '',
    '金额保留：$5 and $10，区间 $5-$10，单个 $12.50，比例 ($5/$10)，货币 US$5，变量 $PATH/$HOME。',
    '',
    '转义与代码：\\$x + y\\$，行内代码 `$x + y$`。',
    '',
    '```bash',
    'echo "$x + y" && echo "$$z$$"',
    '```',
    '',
    '$$',
    '\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a} + \\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix} + \\text{总计}',
    '$$',
    '',
    '错误公式回退：$\\nonexistentcommand{1}$。',
    '',
    '## 流程图（中文与宽图）',
    '',
    '```mermaid',
    'flowchart LR',
    `  ${wideChain}`,
    '```',
    '',
    '## 时序图',
    '',
    '```mermaid',
    'sequenceDiagram',
    '  participant 用户',
    '  participant 预览器',
    '  用户->>预览器: 按空格预览',
    '  预览器-->>用户: 返回静态图',
    '```',
    '',
    '## 类图',
    '',
    '```mermaid',
    'classDiagram',
    '  class 文档 { +String 名称 }',
    '  class 图表 { +render() }',
    '  文档 --> 图表',
    '```',
    '',
    '## 状态图',
    '',
    '```mermaid',
    'stateDiagram-v2',
    '  [*] --> 待渲染',
    '  待渲染 --> 已完成',
    '  已完成 --> [*]',
    '```',
    '',
    '## 实体关系图',
    '',
    '```mermaid',
    'erDiagram',
    '  DOCUMENT ||--o{ DIAGRAM : contains',
    '```',
    '',
    '## 甘特图',
    '',
    '```mermaid',
    'gantt',
    '  title 迭代计划',
    '  dateFormat YYYY-MM-DD',
    '  section 核心',
    '  离线渲染 :a1, 2026-01-01, 5d',
    '  回归测试 :after a1, 3d',
    '```',
    '',
    '## 恶意输入与语法错误',
    '',
    '```mermaid',
    'flowchart TD',
    '  A["<script>window.pwned=1</script><img src=https://evil.invalid/x.png onerror=alert(1)>安全节点"] --> B[目标]',
    '  click A "javascript:alert(1)" "恶意回调"',
    '```',
    '',
    '```mermaid',
    'flowchart TD',
    '  A --> --> --> %%% 语法错误',
    '```',
    '',
  ].join('\n');
  fs.writeFileSync(mdPath, md, 'utf8');

  const { child, client } = await openReader(mdPath, port, 'profile-md');
  const externalRequests = [];
  client.socket.addEventListener('message', ev => {
    try {
      const msg = JSON.parse(ev.data);
      if (msg.method === 'Network.requestWillBeSent') {
        const url = msg.params?.request?.url || '';
        if (!/^(file:|data:|about:|blob:)/i.test(url)) externalRequests.push(url);
      }
    } catch {}
  });
  try {
    await client.send('Network.enable');
    await waitReady(client);
    await waitEnhanced(client);

    // Inspect isolation & rendered srcdoc
    const info = await client.evaluate(`(() => {
      const docFrame = document.querySelector('#content iframe');
      const sbFrame = document.querySelector('iframe.render-sandbox');
      const srcdoc = docFrame?.srcdoc || '';
      const parsed = new DOMParser().parseFromString(srcdoc, 'text/html');
      const imgs = Array.from(parsed.querySelectorAll('.mermaid-scroll img')).map(img => {
        const src = img.getAttribute('src') || '';
        let badNodes = [], badAttrs = [];
        if (src.startsWith('data:image/svg+xml;base64,')) {
          const bin = atob(src.slice('data:image/svg+xml;base64,'.length));
          const bytes = Uint8Array.from(bin, c => c.charCodeAt(0));
          const svgDoc = new DOMParser().parseFromString(new TextDecoder().decode(bytes), 'image/svg+xml');
          for (const el of svgDoc.querySelectorAll('*')) {
            const tag = el.localName.toLowerCase();
            if (['script', 'foreignobject', 'iframe', 'object', 'embed'].includes(tag)) badNodes.push(tag);
            for (const a of Array.from(el.attributes)) {
              const n = a.name.toLowerCase(), v = a.value.trim();
              if (n.startsWith('on') || ((n === 'href' || n === 'xlink:href' || n === 'src') && !v.startsWith('#'))) {
                badAttrs.push(tag + '@' + n + '=' + v);
              }
            }
          }
        }
        return {
          src,
          width: Number(img.getAttribute('width') || 0),
          height: Number(img.getAttribute('height') || 0),
          badNodes,
          badAttrs,
        };
      });
      const failedMermaid = Array.from(parsed.querySelectorAll('.qp-mermaid-error')).map(el => el.textContent);
      const mathTags = parsed.querySelectorAll('.qp-math math').length;
      const failedMath = parsed.querySelectorAll('.qp-math-error').length;
      const hasInlineCodeFoo = Array.from(parsed.querySelectorAll('code')).some(c => c.textContent === '$foo');
      const hasStrongBold = Array.from(parsed.querySelectorAll('strong')).some(s => s.textContent === 'bold');
      const linkHrefs = Array.from(parsed.querySelectorAll('a')).map(a => a.getAttribute('href') || '');
      return {
        docSandbox: docFrame?.getAttribute('sandbox'),
        sbSandbox: sbFrame?.getAttribute('sandbox'),
        modeHidden: document.getElementById('mode').hidden,
        imgCount: imgs.length,
        imgs,
        failedMermaid,
        mathTags,
        failedMath,
        hasInlineCodeFoo,
        hasStrongBold,
        linkHrefs,
        bodyText: parsed.body.textContent,
        srcdoc,
      };
    })()`);

    assert.equal(info.docSandbox, '', 'Document iframe must have empty sandbox');
    assert.equal(info.sbSandbox, 'allow-scripts', 'Renderer sandbox must only allow scripts');
    assert.equal(info.modeHidden, true, 'Markdown #mode button stays hidden in preview mode');
    assert.equal(info.imgCount, 7, `Expected 7 rendered Mermaid diagrams (6 types + sanitized malicious), got ${info.imgCount}`);
    assert.equal(info.failedMermaid.length, 1, 'Expected exactly 1 syntax-error Mermaid fallback');
    assert.match(info.failedMermaid[0], /语法错误/, 'Failed Mermaid block must retain its source code');
    assert(info.imgs[0].width > 900, `Wide flowchart should keep wide natural width, got ${info.imgs[0].width}`);

    for (const img of info.imgs) {
      assert(img.src.startsWith('data:image/svg+xml;base64,'), 'Mermaid output must be static SVG data URL');
      assert(img.width > 0 && img.height > 0, 'Mermaid SVG must have positive dimensions');
      assert.deepEqual(img.badNodes, [], `Sanitized SVG must not contain disallowed elements: ${img.badNodes}`);
      assert.deepEqual(img.badAttrs, [], `Sanitized SVG must not contain external/event attributes: ${img.badAttrs}`);
    }

    assert.equal(info.mathTags, 5, `Expected 5 rendered MathML formulas (4 inline + 1 display), got ${info.mathTags}`);
    assert.equal(info.failedMath, 1, `Expected 1 failed LaTeX fallback, got ${info.failedMath}`);
    assert.equal(info.hasInlineCodeFoo, true, 'Inline code `$foo` after `$5` must stay <code>$foo</code>');
    assert.equal(info.hasStrongBold, true, 'Bold formatting after `$5` must stay <strong>bold</strong>');
    assert(info.linkHrefs.includes('https://example.test/$build$/notes'), 'Link href with $build$ must stay literal');
    assert(info.linkHrefs.includes('https://example.test/$auto$/path'), 'Autolink href with $auto$ must stay literal');
    assert(!info.srcdoc.includes('QPMATH'), 'No QPMATH placeholder may leak into rendered srcdoc');
    for (const literal of ['$5 and $10', '$5-$10', '$12.50', '($5/$10)', 'US$5', '$PATH/$HOME', '$x + y$', '$$z$$']) {
      assert(info.bodyText.includes(literal), `Expected preserved literal: ${literal}`);
    }

    // Search for Chinese node inside Mermaid diagram
    await client.evaluate(`(() => {
      const input = document.getElementById('find');
      input.hidden = false;
      input.value = '按空格预览';
      input.dispatchEvent(new Event('input'));
    })()`);
    await pause(250);
    await waitEnhanced(client);
    const searchInfo = await client.evaluate(`(() => {
      const parsed = new DOMParser().parseFromString(document.querySelector('#content iframe')?.srcdoc || '', 'text/html');
      return {
        mermaidImgs: parsed.querySelectorAll('.mermaid-scroll img').length,
        failedMermaid: parsed.querySelectorAll('.qp-mermaid-error').length,
      };
    })()`);
    assert.equal(searchInfo.mermaidImgs, 1, 'Search for Chinese Mermaid label must render matching diagram');

    // Clear search
    await client.evaluate(`(() => {
      const input = document.getElementById('find');
      input.value = '';
      input.dispatchEvent(new Event('input'));
    })()`);
    await pause(250);
    await waitEnhanced(client);

    // Toggle source view via toggleRaw (Ctrl+R) and back
    await client.evaluate('window.toggleRaw()');
    await waitReady(client);
    const rawState = await client.evaluate(`({
      isTextView: document.getElementById('content').classList.contains('text-view'),
      modeHidden: document.getElementById('mode').hidden,
      hasMermaidFence: document.getElementById('content').textContent.includes('sequenceDiagram'),
      hasLatexSource: document.getElementById('content').textContent.includes('E = mc^2'),
    })`);
    assert.equal(rawState.isTextView, true, 'Ctrl+R should switch Markdown to source view');
    assert.equal(rawState.modeHidden, false, 'Mode button should show in raw view to return');
    assert.equal(rawState.hasMermaidFence, true, 'Source view should display raw Mermaid fence');
    assert.equal(rawState.hasLatexSource, true, 'Source view should display raw LaTeX');

    await client.evaluate('window.toggleRaw()');
    await waitEnhanced(client);
    const backState = await client.evaluate(`({
      isDocView: document.getElementById('content').classList.contains('document-view'),
      modeHidden: document.getElementById('mode').hidden,
      hasImgs: new DOMParser().parseFromString(document.querySelector('#content iframe')?.srcdoc || '', 'text/html').querySelectorAll('.mermaid-scroll img').length,
    })`);
    assert.equal(backState.isDocView, true, 'Second Ctrl+R should return to rendered Markdown');
    assert.equal(backState.modeHidden, true, 'Mode button should hide again in rendered Markdown');
    assert.equal(backState.hasImgs, 7, 'Returning from source view should preserve rendered Mermaid diagrams');

    assert.equal(externalRequests.length, 0, `Unexpected external network requests: ${externalRequests.join(', ')}`);
    console.log('mermaid + latex + search + source toggle + offline isolation: PASS');
  } finally {
    client?.socket.close();
    closeChild(child);
  }
}

async function testPlainMarkdownNoSandbox(port) {
  const { child, client } = await openReader('tests/fixtures/readme.md', port, 'profile-plain-md');
  try {
    await waitReady(client);
    const state = await client.evaluate(`({
      sandboxProp: data.sandbox,
      sandboxFrames: document.querySelectorAll('iframe.render-sandbox').length,
    })`);
    assert.equal(state.sandboxProp, null, 'Plain Markdown must not emit sandbox file');
    assert.equal(state.sandboxFrames, 0, 'Plain Markdown must not mount renderer sandbox');
    console.log('plain markdown lazy-load check: PASS');
  } finally {
    client?.socket.close();
    closeChild(child);
  }
}

async function testPaginatedMarkdown(port) {
  const bigPath = path.join(temp, 'paginated-mermaid-math.md');
  const filler = Array.from({ length: 220 }, (_, i) => `第 ${i + 1} 段：` + '分页填充文本内容用于触发超过 512 KB 的区块分页。'.repeat(65)).join('\n\n');
  const content = [
    '# 第一页图表与公式',
    '',
    '第一页公式：$x^2 + y^2 = z^2$',
    '',
    '```mermaid',
    'flowchart LR',
    '  P1A[第一页节点] --> P1B[结束]',
    '```',
    '',
    filler,
    '',
    '## 末页图表与公式',
    '',
    '末页公式：$$\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}$$',
    '',
    '```mermaid',
    'flowchart LR',
    '  P2A[第二页节点] --> P2B[完成]',
    '```',
  ].join('\n');
  assert(Buffer.byteLength(content, 'utf8') > 512 * 1024);
  fs.writeFileSync(bigPath, content, 'utf8');

  const { child, client } = await openReader(bigPath, port, 'profile-paginated');
  try {
    await waitEnhanced(client);
    const p1 = await client.evaluate(`(() => {
      const parsed = new DOMParser().parseFromString(document.querySelector('#content iframe')?.srcdoc || '', 'text/html');
      return {
        pageInfo: document.getElementById('page-info').textContent,
        footerHidden: document.querySelector('footer').hidden,
        imgs: parsed.querySelectorAll('.mermaid-scroll img').length,
        maths: parsed.querySelectorAll('.qp-math math').length,
      };
    })()`);
    assert.equal(p1.footerHidden, false, 'Paginated Markdown should show pagination footer');
    assert.match(p1.pageInfo, /^1 \/ [2-9]\d* 页$/, `Unexpected page info: ${p1.pageInfo}`);
    assert.equal(p1.imgs, 1, 'Page 1 should render only page 1 Mermaid diagram');
    assert.equal(p1.maths, 1, 'Page 1 should render page 1 formula');

    // Go to last page
    while (!(await client.evaluate("document.getElementById('next').disabled"))) {
      await client.evaluate("document.getElementById('next').click()");
      await waitEnhanced(client);
    }
    const last = await client.evaluate(`(() => {
      const parsed = new DOMParser().parseFromString(document.querySelector('#content iframe')?.srcdoc || '', 'text/html');
      return {
        pageInfo: document.getElementById('page-info').textContent,
        imgs: parsed.querySelectorAll('.mermaid-scroll img').length,
        maths: parsed.querySelectorAll('.qp-math math').length,
      };
    })()`);
    assert.equal(last.imgs, 1, 'Last page should render its Mermaid diagram');
    assert.equal(last.maths, 1, 'Last page should render its display LaTeX formula');
    console.log(`paginated markdown (${last.pageInfo}): PASS`);
  } finally {
    client?.socket.close();
    closeChild(child);
  }
}

async function testTarArchives(portBase) {
  const srcDir = path.join(temp, 'tar-src');
  fs.mkdirSync(path.join(srcDir, 'folder', 'sub'), { recursive: true });
  fs.writeFileSync(path.join(srcDir, 'folder', 'sub', 'note.txt'), 'QuickPeek');
  const tarExe = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe');
  const files = [
    ['tar', path.join(temp, 'sample.tar'), ['-cf', path.join(temp, 'sample.tar'), '-C', srcDir, 'folder']],
    ['tar.gz', path.join(temp, 'sample.tar.gz'), ['-czf', path.join(temp, 'sample.tar.gz'), '-C', srcDir, '.']],
    ['tgz', path.join(temp, 'sample.tgz'), ['-czf', path.join(temp, 'sample.tgz'), '-C', srcDir, 'folder']],
  ];
  for (const [idx, [label, archivePath, args]] of files.entries()) {
    execFileSync(tarExe, args, { windowsHide: true });
    const { child, client } = await openReader(archivePath, portBase + idx, 'profile-tar-' + idx);
    try {
      await waitReady(client);
      for (const name of ['folder', 'sub']) {
        assert(await client.evaluate(`Array.from(document.querySelectorAll('.archive-folder')).some(b=>b.textContent===${JSON.stringify(name)})`), `${label}: missing folder ${name}`);
        await client.evaluate(`Array.from(document.querySelectorAll('.archive-folder')).find(b=>b.textContent===${JSON.stringify(name)}).click()`);
      }
      assert.equal(await client.evaluate("document.querySelector('.archive-file')?.textContent"), 'note.txt');
      assert.match(await client.evaluate("document.querySelector('tbody')?.textContent || ''"), /<0\.1 KB/);
      console.log(`${label} archive UI navigation: PASS`);
    } finally {
      client?.socket.close();
      closeChild(child);
    }
  }
}

(async () => {
  try {
    await testMermaidAndLatex(19920);
    await testPlainMarkdownNoSandbox(19921);
    await testPaginatedMarkdown(19922);
    await testTarArchives(19923);
  } finally {
    try { fs.rmSync(temp, { recursive: true, force: true }); } catch {}
  }
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
