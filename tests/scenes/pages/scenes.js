// All motion is a function of the requested sample. Nothing listens to wall time.
const root = document.querySelector('main');
const header = (title, path, note = 'Saved locally') =>
  `<header><strong>${title}</strong>${path}<small>${note}</small></header>`;

const names = ['coast', 'basin', 'forest', 'marsh', 'ridge', 'delta', 'island', 'valley'];
const files = [
  'overview.md',
  'package.json',
  'stations.csv',
  'index.js',
  'samples.js',
  'series.js',
  'regions.js',
  'routes.js',
  'charts.js',
  'styles.css',
];
function sidebar(title, items, active) {
  return `<aside><b>${title}</b>${items.map((s) => `<div class="${s === active ? 'active' : ''}">${s}</div>`).join('')}</aside>`;
}

const source = Array.from(
  { length: 180 },
  (_, i) => `// Rolling average for ${names[i % 8]} observations, survey ${i + 1}
export function series${i + 1}(readings, window = ${4 + (i % 12)}) {
  const region = "${names[i % 8]}";
  const samples = readings.filter(row => row.region === region);
  const values = samples.map(row => row.temperature);
  return values.map((value, index) => {
    const start = Math.max(0, index + 1 - window);
    const group = values.slice(start, index + 1);
    const total = group.reduce((sum, v) => sum + v, 0);
    return { index, value, mean: total / group.length };
  });
}
`,
).join('\n');

function highlight(line) {
  return line.replace(
    /\/\/.*|"[^"]*"?|\b(?:export|function|return|const|let|new)\b|\b\d+\b/g,
    (token) => {
      const style = token.startsWith('/')
        ? 'comment'
        : token.startsWith('"')
          ? 'str'
          : /^\d/.test(token)
            ? 'num'
            : 'kw';
      return `<span class="${style}">${token}</span>`;
    },
  );
}
function code(text, caret = false) {
  const lines = text.split('\n');
  return lines
    .map(
      (line, i) =>
        `<div><i>${i + 1}</i>${highlight(line)}${caret && i === lines.length - 1 ? '<span class="caret"></span>' : ''}</div>`,
    )
    .join('');
}

const topics = [
  'A changing shoreline',
  'Reading the waterline',
  'Seasonal differences',
  'Checking the record',
  'Field methods',
  'Patterns in the sediment',
];
const notes = [
  'At low tide the channel splits into a web of narrow streams. Some carry sand out to the bay. Others turn inland and disappear into the grass.',
  'The oldest survey maps show a single bend where there are now three. Each winter storm leaves another thin band of gravel at the foot of the bluff.',
  'A second set of observations came from the sheltered side of the inlet. We returned at dawn to repeat the measurements before the wind picked up.',
  'The marks on the gauge are spaced a centimetre apart. Even on a calm day it takes several readings to distinguish a small change in level from passing waves.',
  'In spring, the first green shoots emerge along the edge of the flats. Their roots trap fine silt and gradually raise the bed above the reach of the highest tides.',
  'Fog made the outer stations difficult to find. We followed the edge of the reeds back to the landing, checking the new markers against the sketch in the field book.',
  'To compare the two transects, we matched points by their distance from the old footbridge. That landmark has remained in place throughout the survey.',
];
function prose(n) {
  return `<article><small>RESEARCH NOTES　 /　 COASTAL SURVEY</small><h1>Where the river meets the sea</h1>${Array.from(
    { length: n },
    (_, i) =>
      `<h2>${i + 1}. ${topics[i % 6]}</h2><p>${notes[i % 7]} ${notes[(i + 2) % 7]}</p><p>${notes[(i * 3 + 1) % 7]}</p>`,
  ).join('')}</article>`;
}

function logs(tick) {
  const rows = Math.floor((innerHeight - 80) / 16);
  return Array.from({ length: rows }, (_, row) => {
    const i = tick + row;
    const stamp = new Date(32400000 + i * 83).toISOString().slice(11, 23);
    const status = i % 19 ? '<b>200 OK  </b>' : '<em>304 HIT </em>';
    return `<i>${stamp}</i>  ${status}  worker=${i % 8}  GET /v2/stations/${names[i % 8].padEnd(7)}/samples?batch=${405 + i}   <i>bytes=${1200 + ((i * 79) % 8800)}</i>  ${(1 + ((i * 13) % 411) / 10).toFixed(1)}ms  <b>trace=${(16231437 + i * 7537).toString(16)}</b>`;
  }).join('\n');
}

function dashboard() {
  const charts = ['Samples', 'Uptime', 'Mean latency', 'Observations by station'];
  return (
    header('Telemetry', 'Overview　 /　 All stations', 'Last 7 days') +
    '<div class="cards">' +
    charts
      .map((title, j) => {
        const line = Array.from(
          { length: 100 },
          (_, i) => `${i * 10},${140 - i * 0.7 + 27 * Math.sin(i / 5 + j) + 11 * Math.sin(i * 5 + j)}`,
        ).join(' ');
        return `<div class="card ${j === 3 ? 'wide' : ''}"><small>${title}</small>${['14,209', '99.97%', '12.8 ms', '6 regions'][j]}
        <svg viewBox="0 0 990 220"><polygon fill="#e8f1ff" points="0,220 ${line} 990,220"/><polyline points="${line}" fill="none" stroke="#3475d9" stroke-width="5"/></svg></div>`;
      })
      .join('') +
    '</div>'
  );
}

function landscapes() {
  document.querySelectorAll('.grid canvas').forEach((canvas, j) => {
    const c = canvas.getContext('2d');
    const hue = 175 + j * 31;
    const sky = c.createLinearGradient(0, 0, 0, 245);
    sky.addColorStop(0, `hsl(${hue} 48% 53%)`);
    sky.addColorStop(1, '#ffdbaf');
    c.fillStyle = sky;
    c.fillRect(0, 0, 560, 340);
    c.beginPath();
    c.arc(85 + ((j * 71) % 390), 100 + ((j * 13) % 65), 38, 0, 2 * Math.PI);
    c.fillStyle = '#ffecc1';
    c.fill();
    for (let k = 0; k < 4; k++) {
      c.fillStyle = `hsl(${hue + 35} 31% ${50 - 11 * k}%)`;
      c.beginPath();
      c.moveTo(0, 340);
      for (let x = 0; x <= 560; x++)
        c.lineTo(
          x,
          155 +
            k * 45 +
            39 * Math.sin(x / 88 + j + k * 7) +
            12 * Math.cos(x / 22 + k) +
            4 * Math.sin(x * 3 + j),
        );
      c.lineTo(560, 340);
      c.fill();
    }
  });
}

function setup(scene) {
  let html;
  switch (scene) {
    case 'scroll-doc':
    case 'document':
      html =
        header('Notebook', 'Fieldwork　 /　 Survey report') + prose(scene === 'document' ? 4 : 100);
      break;
    case 'scroll-code':
      html = header('Studio', 'src　 /　 series.js', 'JavaScript') + `<pre>${code(source)}</pre>`;
      break;
    case 'terminal':
      html = header('Terminal', 'Logs　 /　 Collector', 'Live output') + '<div class="logs"></div>';
      break;
    case 'dashboard':
      html = dashboard();
      break;
    case 'photos':
      html =
        header('Library', 'Albums　 /　 Landscapes', '12 images') +
        '<div class="grid">' +
        Array.from(
          { length: 12 },
          (_, i) =>
            `<div><canvas width="560" height="340"></canvas>Survey ${i + 1}　 <small>${names[i % 8]}</small></div>`,
        ).join('') +
        '</div>';
      break;
    case 'window-move':
      html =
        ['Projects', 'Notes', 'Archive', 'Images'].map((s) => `<div class="icon">${s}</div>`).join('') +
        `<div class="window">${header('Notebook', 'Survey report') + prose(4)}</div>`;
      break;
    case 'web-video':
      html =
        header('Screening room', 'Library　 /　 Motion studies', 'Collection 04') +
        '<div class="player"><canvas width="640" height="360"></canvas><div>Ⅱ　 <time></time> / 00:30　　　　　　　　　　　　HD</div><h2>Colour, motion and texture</h2><p>Three studies in procedural imagery. Test patterns, fractal detail and cellular automata.</p></div>';
      break;
    case 'runway':
      html = '<canvas width="1920" height="1080"></canvas>';
      break;
    case 'fullscreen-video':
      html = '<canvas width="640" height="360"></canvas>';
      break;
    case 'chat':
      html =
        header('Messages', 'Fieldwork　 /　 Research') +
        '<div class="split">' +
        sidebar(
          'RECENT',
          ['Survey notes', 'Chart review', 'Daily summary', 'Sampling plan', 'Archive'],
          'Survey notes',
        ) +
        '<div class="thread"><div class="question"></div><b>Research desk</b><p></p></div><div class="compose">Write a message…</div></div>';
      break;
    default:
      html =
        header(
          'Studio',
          'fieldwork　 /　 src　 /　 series.js',
          scene === 'idle' ? '<div class="spinner"></div>' : 'JavaScript',
        ) +
        `<div class="split">${sidebar('EXPLORER', files, 'series.js')}<pre></pre></div><footer>main　　 ✓ No issues <span>Spaces: 2　　 UTF-8　　 JavaScript</span></footer>`;
  }
  const style =
    {
      typing: 'editor',
      idle: 'editor',
      'cursor-only': 'editor',
      'typing-dark': 'editor dark',
      'window-move': 'desktop',
      'fullscreen-video': 'full',
      runway: 'full',
      'scroll-code': 'editor',
    }[scene] ?? scene;
  root.innerHTML = `<section class="${style}">${html}</section>`;
  if (scene === 'photos') landscapes();
  if (['editor', 'idle', 'cursor-only'].includes(scene))
    document.querySelector('pre').innerHTML = code(
      source.split('\n').slice(0, 25).join('\n'),
      scene === 'idle',
    );
}

// Perspective slalom. The camera follows a bending course through illuminated gates.
function runway(canvas, t) {
  const c = canvas.getContext('2d');
  const { width: w, height: h } = canvas;
  const horizon = h * (0.43 + 0.055 * Math.sin(3 * t));
  const sky = c.createLinearGradient(0, 0, 0, h);
  sky.addColorStop(0, '#142449');
  sky.addColorStop(horizon / h, '#fb9171');
  sky.addColorStop(1, '#192344');
  c.fillStyle = sky;
  c.fillRect(0, 0, w, h);
  c.fillStyle = '#fff5b8';
  c.beginPath();
  c.arc(w * (0.5 + 0.3 * Math.sin(t)), horizon - 140, 78, 0, 2 * Math.PI);
  c.fill();
  const progress = 8 * t;
  for (let i = 36; i >= 0; --i) {
    const z = i + 1 - (progress % 1);
    const s = w / (z + 0.45);
    const x = w / 2 + w * 0.18 * Math.sin(t * 2 + z / 9);
    const y = horizon + s * 0.55;
    const n = i + Math.floor(progress);
    c.fillStyle = n % 2 ? '#283952' : '#304369';
    c.fillRect(x - s, y - 0.55 * s / (z + 1.45), 2 * s, 0.55 * s / (z + 1.45) + 1);
    c.lineWidth = s * 0.035;
    c.strokeStyle = n % 4 ? '#8bbadc' : '#98fced';
    c.beginPath();
    c.moveTo(x - s, y - s * (n % 4 ? 0.16 : 1.15));
    c.lineTo(x - s, y);
    c.lineTo(x + s, y);
    c.lineTo(x + s, y - s * (n % 4 ? 0.16 : 1.15));
    if (!(n % 4)) c.lineTo(x - s, y - s * 1.15);
    c.stroke();
  }
  c.fillStyle = '#101a30';
  c.fillRect(24, 24, 480, 68);
  c.font = 'bold 26px Menlo, monospace';
  c.fillStyle = '#c0ffef';
  c.fillText('GATE ' + String(Math.floor(progress / 4)).padStart(2, '0') + '    SPEED  288 km/h', 46, 68);
  c.fillRect(w / 2 - 24, h / 2, 48, 3);
  c.fillRect(w / 2, h / 2 - 24, 3, 48);
}

// Render the identical owned artwork for the display-paced mirror player.
let offscreen;
window.runwayFrame = (tick) => {
  if (!offscreen) {
    offscreen = document.createElement('canvas');
    offscreen.width = 1920;
    offscreen.height = 1080;
  }
  runway(offscreen, tick / 60);
  return offscreen.toDataURL().split(',')[1];
};
// The caller supplies integer virtual ticks, including the exact JPEG for video ticks.
let current;
window.render = async ({ scene, tick, ms, jpeg, part, external }) => {
  if (scene !== current) {
    setup(scene);
    current = scene;
  }
  const find = (s) => document.querySelector(s);
  switch (scene) {
    case 'runway':
      runway(find('canvas'), ms / 1000);
      break;
    case 'idle':
      find('.spinner').style.transform = `rotate(${tick * 30}deg)`;
      find('.caret').style.visibility = tick % 12 < 6 ? 'visible' : 'hidden';
      break;
    case 'typing':
    case 'typing-dark':
      find('pre').innerHTML = code(
        source.slice(0, source.indexOf('export function series2') + tick),
        true,
      );
      find('pre').scrollTop = find('pre').scrollHeight;
      break;
    case 'terminal':
      find('.logs').innerHTML = logs(tick);
      break;
    case 'scroll-doc':
    case 'scroll-code': {
      const phase = ms / 5000;
      const u = phase % 1;
      const fast = Math.floor(phase) % 2;
      const offset = Math.floor(phase / 2) * 5100 + (fast ? 600 + 4500 * (1 - (1 - u) ** 3) : 600 * u);
      find('section').scrollTop = Math.round(offset * devicePixelRatio) / devicePixelRatio;
      break;
    }
    case 'window-move': {
      const angle = (ms * Math.PI) / 5000;
      const width = Math.min(innerWidth - 24, Math.round(700 + 110 * Math.cos(1.7 * angle)));
      const height = Math.min(innerHeight - 24, Math.round(505 + 95 * Math.sin(1.3 * angle)));
      const left = Math.round((innerWidth - width) * (0.5 + 0.42 * Math.sin(angle)));
      const top = Math.round((innerHeight - height) * (0.5 + 0.4 * Math.cos(1.4 * angle)));
      find('.window').style.cssText = `left:${left}px;top:${top}px;width:${width}px;height:${height}px`;
      return [left + width - 2, top + height - 2];
    }
    case 'chat':
      find('.question').textContent = [
        'What changed along the coast?',
        'How were the measurements taken?',
        'Summarize the survey notes.',
        'What should we check next?',
      ][part];
      find('.thread p').textContent = notes
        .slice(part)
        .concat(notes.slice(0, part))
        .join('\n\n')
        .slice(0, tick * 3);
      find('.thread').style.transform =
        `translateY(-${Math.max(0, find('.thread p').offsetHeight - innerHeight + 370)}px)`;
      break;
    case 'web-video':
    case 'fullscreen-video': {
      if (!external) {
        const img = new Image();
        img.src = 'data:image/jpeg;base64,' + jpeg;
        await img.decode();
        if (current !== scene) return;
        find('canvas').getContext('2d').drawImage(img, 0, 0);
      }
      if (find('time'))
        find('time').textContent = '00:' + String(Math.floor(ms / 1000)).padStart(2, '0');
      break;
    }
  }
};

// Optional 960-point desktop rendered at 2x inside the owned 1080p fixture.
function desktop(t, tick, x, y) {
  const overview = t >= 28 && t < 31;
  const hidden = t >= 31 && t < 34;
  const top = t >= 23 && t < 28 ? y / 2 - 12 : 98;
  const left = t >= 23 && t < 28 ? x / 2 - 150 : 320;
  const line = 'const sample = await readShoreline();'.slice(0, tick);
  const scroll = t >= 16 && t < 23 ? tick * 4 : 0;
  root.innerHTML = `<div style="zoom:2;width:960px;height:540px;position:relative;
    background:${overview ? '#131722' : 'linear-gradient(135deg,#16334c,#974054)'};color:white;font:12px system-ui">
    <div style="background:#1119;padding:4px">　 Finder　　 File　 Edit　 View　 Go　 Window　 Help</div>
    <div style="display:${hidden ? 'none' : 'block'}">
    <article style="position:absolute;top:50px;left:20px;padding:0;background:#fff;color:#21324a;width:580px;
      height:460px;overflow:hidden;border-radius:9px;transform-origin:left top;transform:scale(${overview ? .72 : 1})">
      <div style="padding:10px;background:#e1e5eb">● ● ●　　 ‹　 ›　　　　🔒 survey.local / field-notes</div>
      <div style="padding:15px 40px;font:15px/1.5 Georgia"><h2>Field notes</h2>
      ${topics.map((topic,i)=>`<h3>${topic}</h3><p>${notes[i]}</p>`).join('')}</div></article>
    <div style="position:absolute;top:${top}px;left:${overview ? 480 : left}px;width:600px;height:370px;
      border-radius:8px;background:#151a23;overflow:hidden;box-shadow:0 12px 30px #0006;
      transform-origin:left top;transform:scale(${overview ? .73 : 1})">
      <div style="padding:8px;background:#323844">● ● ●　　　　 series.js — Editor</div>
      <div style="overflow:hidden"><pre style="padding:0;margin:10px;color:#93e4ca;font:12px/17px Menlo;transform:translateY(-${scroll}px)">${line}│
${source.slice(0,5000)}</pre></div></div></div></div>`;
}
