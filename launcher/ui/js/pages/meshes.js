// (K-OMSI) Meshes: a bus's parts moved and turned without a 3D program. The buses on the left,
// the chosen one large in the middle - outside, from a passenger's seat or from the driver's -
// where a click picks the part under it, and on the right the sliders that move it, Save
// (the moves kept beside the model's cfg, `<model>.cfg.moves`, which every bus of that model
// reads) and the parts moved so far. The game draws and moves the bus: see omsi-app's
// `launcher/showroom/mesh.rs`.

import { html, useState, useRef } from '../../vendor/preact-htm.js';
import { BusPreview } from '../preview.js';
import { useStore } from '../store.js';
import { t } from '../i18n.js';
import { Icon } from '../icons.js';
import { Empty, PageHead, Search } from '../ui.js';
import { selectableVehicles, canPreviewBus } from '../data.js';
import { families } from './bus-picker.js';

const AXES = [['Across', -2, 2, 0.005, ' m'], ['Along', -2, 2, 0.005, ' m'], ['Up', -2, 2, 0.005, ' m'], ['Turn', -180, 180, 0.5, '°'], ['Tilt', -180, 180, 0.5, '°'], ['Roll', -180, 180, 0.5, '°']];

/** What the last Save did, in the page's language. */
function saved(msg) {
  if (!msg) return null;
  if (msg.error) return `${t('Not saved')}: ${msg.error}`;
  if (!msg.saved) return `${t('No mesh moved, file taken away')}: ${msg.path}`;
  return `${msg.saved} ${t('meshes saved')}: ${msg.path}`;
}

function MeshPanel({ meshes, ask }) {
  const [local, setLocal] = useState(null);
  const chosen = meshes?.mesh || null;
  // (the sliders show what was just set until the game's answer has it)
  const move = local && chosen && local.index === chosen.index ? local.move : chosen?.move;
  const setAxis = (k, value) => {
    const m = [...(move || [0, 0, 0, 0, 0, 0])];
    m[k] = value;
    setLocal({ index: chosen.index, move: m });
    ask({ set: m });
  };
  if (meshes?.allowed === false) return html`<div class="mesh-panel"><p class="muted">${t('Meshes cannot be moved in a multiplayer session')}</p></div>`;
  return html`<div class="mesh-panel">
    ${!chosen ? html`<p class="muted">${t('Click a part of the bus to pick it')}</p>` : html`
      <b class="mesh-name" title=${chosen.name}>${chosen.index}  ${chosen.name}</b>
      ${AXES.map(([label, min, max, step, unit], k) => html`<label class="mesh-axis">
        <span>${t(label)}</span>
        <input type="range" min=${min} max=${max} step=${step} value=${move[k]} onInput=${(e) => setAxis(k, parseFloat(e.currentTarget.value))} />
        <em>${move[k].toFixed(unit === '°' ? 1 : 3)}${unit}</em>
      </label>`)}
      <div class="row">
        <button type="button" class="btn primary" onClick=${() => ask({ save: true })}><${Icon} name="save" size=${16} /> ${t('Save')}</button>
        <button type="button" class="btn" onClick=${() => (setLocal(null), ask({ reset: true }))}>${t('As the model has it')}</button>
      </div>`}
    ${meshes?.msg && html`<small class="muted selectable">${saved(meshes.msg)}</small>`}
    ${meshes?.moved?.length > 0 && html`<h3>${t('Moved meshes')}</h3>
      <div class="mesh-moved">
        ${meshes.moved.map(([i, name]) => html`<div class=${'list-item' + (chosen?.index === i ? ' on' : '')} onClick=${() => ask({ select: i })}>
          <span class="ellipsis" title=${name}>${i}  ${name}</span>
        </div>`)}
      </div>`}
  </div>`;
}

export function MeshesPage() {
  const s = useStore();
  const [q, setQ] = useState('');
  const [sel, setSel] = useState(s.choice.bus);
  const [open, setOpen] = useState(() => new Set());
  const [meshes, setMeshes] = useState(null);
  const control = useRef(null);
  const all = selectableVehicles(s.choice).filter((v) => canPreviewBus(v));
  const ql = q.trim().toLowerCase();
  const list = all
    .filter((v) => !ql || `${v.name} ${v.manufacturer} ${v.type_name} ${v.folder}`.toLowerCase().includes(ql))
    .sort((a, b) => (a.manufacturer || '').localeCompare(b.manufacturer || '') || a.name.localeCompare(b.name));
  const fams = families(list);
  const v = all.find((x) => x.file === sel);
  const choose = (file) => {
    if (file === sel) return;
    setSel(file);
    setMeshes(null);
  };
  const ask = (m) => control.current?.ask(m);
  return html`<div class="mesh-page">
    <${PageHead} title="Meshes" text="Move a bus's parts without a 3D program: the moves are kept beside the model's cfg." />
    <div class="mesh-grid">
      <div class="mesh-buses">
        <${Search} value=${q} onInput=${setQ} placeholder="Search buses" />
        <div class="list">
          ${list.length === 0 && html`<${Empty} icon="bus" title="No bus found" />`}
          ${fams.map((f) => {
            const one = f.versions.length === 1;
            const shown = one || open.has(f.key) || !!ql;
            const row = (x, label, indent) => html`<div class=${'list-item' + (x.file === sel ? ' on' : '')} style=${indent ? 'padding-left:26px' : ''} onClick=${() => choose(x.file)}>
              <div class="grow" style="min-width:0"><div class="title ellipsis" title=${label}>${label}</div>${!indent && html`<div class="sub ellipsis">${x.manufacturer || ''}</div>`}</div>
            </div>`;
            if (one) return row(f.versions[0].v, f.versions[0].v.type_name || f.versions[0].v.name, false);
            return html`<div class="list-item" onClick=${() => setOpen((o) => { const n = new Set(o); n.has(f.key) ? n.delete(f.key) : n.add(f.key); return n; })}>
                <div class="grow" style="min-width:0"><div class="title ellipsis" title=${f.name}>${f.name}</div><div class="sub ellipsis">${f.maker}</div></div>
                <${Icon} name=${shown ? 'down' : 'right'} size=${18} />
              </div>
              ${shown && f.versions.map((x) => row(x.v, x.label, true))}`;
          })}
        </div>
      </div>
      <div class="mesh-stage">
        ${v ? html`<${BusPreview} key=${v.file} class="stage-fill" editor onMeshes=${setMeshes} control=${control} look=${{ bus: v.file, paint: '', map: s.choice.map, weather: s.choice.weather, time: s.choice.time, date: s.choice.date }} />`
          : html`<${Empty} icon="bus" title="Choose a bus on the left" />`}
      </div>
      <${MeshPanel} meshes=${meshes} ask=${ask} />
    </div>
  </div>`;
}
