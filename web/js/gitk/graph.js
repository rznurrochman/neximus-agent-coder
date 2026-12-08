// The commit graph of the Git menu: which lane (column) each commit sits in, and the lines between them, drawn as
// one SVG beside the rows. Lanes never move sideways once a line is in them, which keeps long lines straight;
// a branch that starts or ends bends into its neighbour's lane with a curve, as in GitKraken.

export const ROW_H = 28;
export const LANE_W = 16;
export const PAD = 12;
export const LANE_COLORS = ['#4da3ff', '#f472b6', '#34d399', '#fbbf24', '#a78bfa', '#22d3ee', '#fb923c', '#f87171', '#a3e635', '#e879f9', '#60a5fa', '#2dd4bf'];

export const laneColor = (i) => LANE_COLORS[i % LANE_COLORS.length];
export const laneX = (i) => PAD + i * LANE_W;

// commits: [{ sha, parents }] newest first. Returns one entry per commit:
//   lane: its column; before / after: what each lane waits for above / below the row;
//   joins: lanes that end in this commit (branches merged into it, seen from above);
//   parents: the lanes its lines go down to.
export function layout(commits) {
  const lanes = [];
  const rows = [];
  let width = 1;
  const free = () => {
    const i = lanes.indexOf(null);
    if (i !== -1) return i;
    lanes.push(null);
    return lanes.length - 1;
  };
  for (const c of commits) {
    const before = lanes.slice();
    let lane = lanes.indexOf(c.sha);
    if (lane === -1) lane = free();
    const joins = [];
    for (let i = 0; i < lanes.length; i++) {
      if (i !== lane && lanes[i] === c.sha) {
        joins.push(i);
        lanes[i] = null;
      }
    }
    const parents = [];
    const [first, ...others] = c.parents;
    if (first === undefined) lanes[lane] = null;
    else {
      // the parent already waits in a lane further left: join it there. One further right waits too, and
      // joins this lane at the parent (so a first-parent line stays as far left as it can)
      const there = lanes.indexOf(first);
      if (there !== -1 && there < lane) {
        lanes[lane] = null;
        parents.push(there);
      } else {
        lanes[lane] = first;
        parents.push(lane);
      }
    }
    for (const p of others) {
      let j = lanes.indexOf(p);
      if (j === -1) {
        j = free();
        lanes[j] = p;
      }
      parents.push(j);
    }
    while (lanes.length && lanes[lanes.length - 1] === null) lanes.pop();
    rows.push({ sha: c.sha, lane, before, after: lanes.slice(), joins, parents });
    width = Math.max(width, before.length, lanes.length, lane + 1);
  }
  return { rows, width };
}

const curve = (x1, y1, x2, y2) => (x1 === x2 ? `M${x1} ${y1}V${y2}` : `M${x1} ${y1}C${x1} ${(y1 + y2) / 2} ${x2} ${(y1 + y2) / 2} ${x2} ${y2}`);

// The SVG of the whole graph. maxLanes: lanes shown (wider graphs are cut off at the right).
// nodes: per row { kind: 'commit' | 'merge' | 'wip' | 'stash', head } for the dot's look.
export function graphSvg({ rows, width }, nodes, maxLanes = 14) {
  const shown = Math.min(width, maxLanes);
  const w = laneX(shown - 1) + PAD;
  const h = rows.length * ROW_H;
  const paths = new Map(); // color -> d
  const add = (color, d) => paths.set(color, (paths.get(color) ?? '') + d);
  const dots = [];
  rows.forEach((row, r) => {
    const top = r * ROW_H;
    const mid = top + ROW_H / 2;
    const bottom = top + ROW_H;
    row.before.forEach((sha, i) => {
      if (sha === null || i >= maxLanes) return;
      if (sha === row.sha) add(laneColor(i), curve(laneX(i), top, laneX(Math.min(row.lane, maxLanes - 1)), mid));
      else if (row.after[i] === sha) add(laneColor(i), `M${laneX(i)} ${top}V${bottom}`);
    });
    for (const j of row.parents) {
      if (j >= maxLanes && row.lane >= maxLanes) continue;
      add(laneColor(j === row.lane ? row.lane : j), curve(laneX(Math.min(row.lane, maxLanes - 1)), mid, laneX(Math.min(j, maxLanes - 1)), bottom));
    }
    const x = laneX(Math.min(row.lane, maxLanes - 1));
    const color = laneColor(row.lane);
    const node = nodes[r] ?? {};
    if (node.kind === 'wip') dots.push(`<circle class="gk-dot wip" cx="${x}" cy="${mid}" r="6" stroke="${color}"/>`);
    else if (node.kind === 'merge') dots.push(`<circle class="gk-dot merge" cx="${x}" cy="${mid}" r="4.5" fill="${color}"/>`);
    else dots.push(`<circle class="gk-dot${node.head ? ' head' : ''}" cx="${x}" cy="${mid}" r="${node.head ? 7 : 6}" fill="var(--gk-dot-fill, #0b1426)" stroke="${color}"/>${node.initials ? `<text class="gk-ini" x="${x}" y="${mid + 3}" fill="${color}">${node.initials}</text>` : ''}`);
  });
  const lines = [...paths].map(([color, d]) => `<path d="${d}" stroke="${color}"/>`).join('');
  return { svg: `<svg class="gk-graph-svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" aria-hidden="true"><g class="gk-lines">${lines}</g>${dots.join('')}</svg>`, width: w };
}
