// A stand-in for Zalo's text field in the UI tests: Zalo runs on Electron 22, whose Chromium
// speaks text-input v1 (Chromium dropped it after 148). One window with one input; whatever
// reaches the input is written to $CLIP_DIR/v1-typed, its compositions to $CLIP_DIR/v1-composing.
const { app, BrowserWindow } = require('electron');
const fs = require('fs');
const path = require('path');

const out = process.env.CLIP_DIR;
fs.writeFileSync(path.join(out, 'v1-started'), process.versions.electron + '\n');
const page = `<!doctype html><meta charset="utf-8"><title>Zalo</title>
<body style="margin:0;background:#eef3ff;font:18px sans-serif">
<input id="f" autofocus placeholder="Electron 22, text-input v1"
  style="position:absolute;left:24px;top:24px;width:420px;height:48px;font:18px sans-serif">
<script>
  const f = document.getElementById('f');
  f.addEventListener('input', () => { document.title = 'typed:' + f.value; });
  f.addEventListener('compositionupdate', e => { document.title = 'composing:' + e.data; });
</script>`;

app.whenReady().then(() => {
  console.log('chathub-v1-stand-in ready');
  const win = new BrowserWindow({ width: 800, height: 600, title: 'Zalo', autoHideMenuBar: true });
  win.webContents.on('page-title-updated', (_e, title) => {
    for (const [prefix, file] of [['typed:', 'v1-typed'], ['composing:', 'v1-composing']]) {
      if (title.startsWith(prefix)) fs.appendFileSync(path.join(out, file), title.slice(prefix.length) + '\n');
    }
  });
  win.loadURL('data:text/html;charset=utf-8,' + encodeURIComponent(page));
});
app.on('window-all-closed', () => app.quit());
