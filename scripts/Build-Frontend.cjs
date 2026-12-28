// Installer preflight uses Node.js. cargo build also assembles the page in build.rs.
const fs = require('node:fs');
const path = require('node:path');
const root = path.resolve(__dirname, '..');
const read = file => fs.readFileSync(path.join(root, 'frontend', file), 'utf8');
let html = read('index.html').replaceAll('%%theme%%', 'dark');
for (const file of ['style.css', 'transcript.css', 'flow.css', 'shell.css', 'icons.js', 'transcript.js', 'app.js']) {
  html = html.replaceAll('%%' + file + '%%', () => read(file));
}
for (const file of ['flow.js', 'inspector.js']) {
  html = html.replaceAll('/*%%' + file + '%%*/', () => read(file));
}
html = html.replace('<body>', '<body><script>' + read('transport.js') + '</script>');
html = html.replace('img-src data:;', 'img-src data:; connect-src ipc: http://ipc.localhost;');
if (/%%[A-Za-z.]+%%/.test(html)) throw new Error('Unresolved frontend placeholder');
const output = path.join(root, 'build', 'frontend');
fs.mkdirSync(output, {recursive: true});
fs.writeFileSync(path.join(output, 'index.html'), html);
