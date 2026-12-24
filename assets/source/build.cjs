const fs = require('node:fs');
const path = require('node:path');
const paths = require('./paths.json');
const palette = require('./colors.json');

function render(name, fields) {
  const source = fs.readFileSync(path.join(__dirname, 'templates', name + '.svg.in'), 'utf8');
  return source.replace(/\{\{([\w.]+)\}\}/g, (_, key) => {
    const value = key.split('.').reduce((obj, part) => obj?.[part], fields);
    if (typeof value !== 'string') throw new Error(`Missing SVG field ${key} in ${name}`);
    return value;
  });
}

function write(file, data) {
  const destination = path.resolve(__dirname, '..', file);
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  fs.writeFileSync(destination, data);
}

for (const mode of ['light', 'dark']) {
  const fields = { ...paths, colors: palette[mode] };
  const logo = render('bonfire', fields).trim();
  const letters = render('letters', fields).trim();
  write(mode === 'light' ? 'brand/mark.svg' : 'brand/mark-dark.svg', render('mark', { logo }));
  for (const layout of ['wordmark', 'horizontal', 'stacked']) {
    write(`brand/${layout}-${mode}.svg`, render(layout, { logo, letters }));
  }
  for (const suffix of ['kgr', 'kbc']) {
    write(`icons/${suffix}-${mode}.svg`, render(suffix, fields));
  }
  if (mode === 'dark') write('brand/app.svg', render('app', { logo }));
}

for (const [tone, mono] of [['black', '#000'], ['white', '#fff']]) {
  write(`brand/mono-${tone}.svg`, render('mono', { mark: paths.mark, mono }));
}
for (const name of ['document', 'favicon']) {
  write(`brand/${name}.svg`, render(name, paths));
}
write('icons/kapp.svg', render('kapp', paths));

if (process.argv.includes('--png')) {
  const { Resvg } = require('@resvg/resvg-js');
  const app = fs.readFileSync(path.join(__dirname, '../brand/app.svg'));
  const renderer = new Resvg(app, {
    fitTo: { mode: 'width', value: 256 },
    font: { loadSystemFonts: false },
  });
  write('../editors/vscode/icon.png', renderer.render().asPng());
}
