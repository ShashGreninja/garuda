import { deflateSync } from 'node:zlib';
import { mkdirSync, writeFileSync } from 'node:fs';

// Orthographic studio renders of a milled cylinder and a raised, faceted face.
const TAU = Math.PI * 2;
const unit = (vector) => {
  const length = Math.hypot(...vector);
  return vector.map((value) => value / length);
};
const clamp = (value, min = 0, max = 1) => Math.min(max, Math.max(min, value));
const mix = (a, b, amount) => a + (b - a) * amount;
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

const designs = [
  {
    name: 'ether',
    size: 760,
    view: [0.54, 0.25, 0.84],
    roll: -0.17,
    metal: [0.73, 0.8, 0.92],
    stamp: [0.11, 0.2, 0.74],
  },
  {
    name: 'ephemery',
    size: 560,
    view: [-0.45, 0.25, 0.9],
    roll: 0.13,
    metal: [0.72, 0.84, 0.53],
    stamp: [0.1, 0.22, 0.13],
  },
  {
    name: 'sepolia',
    size: 560,
    view: [0.56, 0.14, 0.85],
    roll: -0.23,
    metal: [0.51, 0.66, 0.96],
    stamp: [0.1, 0.18, 0.61],
  },
  {
    name: 'hoodi',
    size: 560,
    view: [-0.27, 0.37, 0.88],
    roll: -0.1,
    metal: [0.91, 0.66, 0.43],
    stamp: [0.43, 0.18, 0.09],
  },
  {
    name: 'usdc',
    size: 560,
    view: [0.42, 0.2, 0.9],
    roll: 0.18,
    metal: [0.63, 0.79, 0.97],
    stamp: [0.09, 0.33, 0.71],
  },
];

function markAt(x, y, name) {
  if (name === 'usdc') {
    const radius = Math.hypot(x, y);
    const sideArc = Math.abs(radius - 0.44) < 0.055 && Math.abs(y) < 0.32;
    const top = Math.hypot((x - 0.07) * 1.1, (y - 0.14) * 1.65);
    const bottom = Math.hypot((x + 0.07) * 1.1, (y + 0.14) * 1.65);
    const curl =
      (Math.abs(top - 0.155) < 0.058 && (x < 0.14 || y > 0.14)) ||
      (Math.abs(bottom - 0.155) < 0.058 && (x > -0.14 || y < -0.14));
    return sideArc || curl || (Math.abs(x) < 0.035 && Math.abs(y) < 0.35)
      ? 0.83
      : 0;
  }

  const halfWidth = 0.338;
  const distance = Math.abs(x) / halfWidth;
  if (distance > 1) return 0;
  const top = 0.55 - 0.58 * distance;
  const seam = -0.23 + 0.2 * distance;
  if (y < top && y > seam) {
    const lowerFacet = y < 0.115 - 0.145 * distance;
    return x < 0 ? (lowerFacet ? 0.57 : 0.96) : lowerFacet ? 0.4 : 0.72;
  }
  if (y < seam - 0.047 && y > -0.57 + 0.49 * distance) {
    return x < 0 ? 0.95 : 0.58;
  }
  return 0;
}

function surfaceDistance(x, y, z, name) {
  const radius = Math.hypot(x, y);
  const angle = Math.atan2(y, x);
  const reeding =
    0.008 *
    (0.5 + 0.5 * Math.cos(angle * 144)) ** 2 *
    clamp((0.12 - Math.abs(z)) / 0.035);
  const radial = radius - 0.955 + reeding;
  const rim = Math.abs(z) - 0.112;
  const cylinder =
    Math.hypot(Math.max(radial, 0), Math.max(rim, 0)) +
    Math.min(Math.max(radial, rim), 0) -
    0.035;

  if (radius > 0.94 || z < 0.08) return cylinder;
  const face =
    0.133 +
    0.013 * Math.exp(-((radius - 0.88) ** 2) / 0.00016) +
    0.006 * Math.exp(-((radius - 0.76) ** 2) / 0.00008);
  const stamp = radius < 0.64 && markAt(x, y, name) > 0 ? 0.023 : 0;
  return Math.max(cylinder - stamp, z - face - stamp);
}

const key = unit([-0.56, 0.73, 0.81]);
const fill = unit([0.82, -0.13, 0.47]);

function shade(x, y, z, view, design) {
  const epsilon = 0.0025;
  const distance = (px, py, pz) => surfaceDistance(px, py, pz, design.name);
  const normal = unit([
    distance(x + epsilon, y, z) - distance(x - epsilon, y, z),
    distance(x, y + epsilon, z) - distance(x, y - epsilon, z),
    distance(x, y, z + epsilon) - distance(x, y, z - epsilon),
  ]);
  const radius = Math.hypot(x, y);
  const angle = Math.atan2(y, x);
  const stamp = z > 0.13 && radius < 0.64 ? markAt(x, y, design.name) : 0;
  const ticks =
    z > 0.11 &&
    radius > 0.798 &&
    radius < (Math.cos(angle * 12) > 0.95 ? 0.847 : 0.828) &&
    Math.cos(angle * 72) > 0.9;
  const reflected = normal.map(
    (axis, i) => axis * 2 * dot(normal, view) - view[i],
  );
  const panel =
    0.72 *
    Math.exp(
      -((reflected[0] + 0.31) ** 2) / 0.29 - (reflected[1] - 0.63) ** 2 / 0.15,
    );
  const strip =
    0.59 * Math.exp(-((reflected[0] + reflected[1] * 0.3 - 0.75) ** 2) / 0.018);
  const sweep = 0.28 * Math.cos((x * 0.68 - y * 0.91 + z * 0.2) * 2.45);
  const grain =
    (Math.sin(radius * 2400) + Math.sin(radius * 694 + angle * 5)) * 0.012 +
    Math.sin(x * 2483 + y * 919) * Math.sin(y * 2377) * 0.018;
  const light =
    0.42 +
    0.33 * clamp(dot(normal, key)) +
    0.16 * clamp(dot(normal, fill)) +
    panel +
    strip +
    sweep +
    grain;

  return design.metal.map((metal, channel) => {
    const base = stamp ? design.stamp[channel] * (0.38 + stamp * 0.93) : metal;
    const reflection = stamp ? 0.1 * (panel + strip) : 0.16 * (panel + strip);
    const value = (base * light + reflection) * (ticks ? 0.55 : 1);
    return Math.round(255 * clamp(value) ** 0.76);
  });
}

function render(design, filename = design.name) {
  const { size, roll } = design;
  const view = unit(design.view);
  const right = unit([view[2], 0, -view[0]]);
  const up = [
    (-view[1] * right[0] * view[0]) / view[2],
    Math.hypot(view[0], view[2]),
    -view[1] * right[0],
  ];
  const rows = Buffer.alloc(size * (size * 4 + 1));
  const cos = Math.cos(roll);
  const sin = Math.sin(roll);

  for (let row = 0; row < size; row++) {
    for (let col = 0; col < size; col++) {
      const screenX = ((col + 0.5 - size / 2) * 2.13) / size;
      const screenY = ((size / 2 - row - 0.5) * 2.13) / size;
      if (Math.hypot(screenX, screenY) > 1.035) continue;
      const horizontal = screenX * cos + screenY * sin;
      const vertical = -screenX * sin + screenY * cos;
      const origin = right.map(
        (axis, i) => axis * horizontal + up[i] * vertical,
      );
      let depth = 1.18;
      let closest = Infinity;

      for (let step = 0; step < 42 && depth > -1.15; step++) {
        const x = origin[0] + view[0] * depth;
        const y = origin[1] + view[1] * depth;
        const z = origin[2] + view[2] * depth;
        const distance = surfaceDistance(x, y, z, design.name);
        if (distance < 0.0021) {
          const offset = row * (size * 4 + 1) + 1 + col * 4;
          const rgb = shade(x, y, z, view, design);
          rows.set([...rgb, 255], offset);
          break;
        }
        if (distance > closest + 0.07) break;
        closest = Math.min(distance, closest);
        depth -= distance * 0.83;
      }
    }
  }

  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header[8] = 8;
  header[9] = 6;
  const png = Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(filterRows(rows, size))),
    chunk('IEND', Buffer.alloc(0)),
  ]);
  writeFileSync(
    new URL(`../public/assets/${filename}.png`, import.meta.url),
    png,
  );
}

function filterRows(rows, size) {
  const stride = size * 4 + 1;
  const filtered = Buffer.alloc(rows.length);
  for (let start = 0; start < rows.length; start += stride) {
    filtered[start] = 4;
    for (let column = 1; column < stride; column++) {
      const index = start + column;
      const left = column > 4 ? rows[index - 4] : 0;
      const up = start ? rows[index - stride] : 0;
      const diagonal = start && column > 4 ? rows[index - stride - 4] : 0;
      const predict = left + up - diagonal;
      const a = Math.abs(predict - left);
      const b = Math.abs(predict - up);
      const c = Math.abs(predict - diagonal);
      const nearest = a <= b && a <= c ? left : b <= c ? up : diagonal;
      filtered[index] = rows[index] - nearest;
    }
  }
  return filtered;
}

function chunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const payload = Buffer.concat([Buffer.from(type), data]);
  let crc = 0xffffffff;
  for (const byte of payload) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++)
      crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
  }
  const checksum = Buffer.alloc(4);
  checksum.writeUInt32BE((crc ^ 0xffffffff) >>> 0);
  return Buffer.concat([length, payload, checksum]);
}

for (const design of designs) render(design);

// Sample the same solid under a moving camera so the rim and reflections change
// with the scroll position. Each frame also works on a local file URL.
mkdirSync(new URL('../public/assets/turn/', import.meta.url), {
  recursive: true,
});
for (let frame = 0; frame < 25; frame++) {
  const yaw = ((-65 + frame * 5.4) * Math.PI) / 180;
  render(
    { ...designs[0], size: 384, view: [Math.sin(yaw), 0.13, Math.cos(yaw)] },
    'turn/' + frame,
  );
}

const paperSize = 480;
const stride = paperSize * 4 + 1;
const paper = Buffer.alloc(stride * paperSize);
// Piecewise planar patches and their crease lines scatter the studio light.
function folds(u, v, count) {
  const x = u * count + 0.16 * Math.sin(v * TAU * 2);
  const y = v * count + 0.19 * Math.cos(u * TAU * 3);
  const i = Math.floor(x),
    j = Math.floor(y),
    fx = x - i,
    fy = y - j;
  const height = (a, b) =>
    Math.sin(
      (((a % count) + count) % count) * 12.75 +
        (((b % count) + count) % count) * 79.35,
    );
  const a = height(i, j),
    b = height(i + 1, j),
    c = height(i, j + 1),
    d = height(i + 1, j + 1);
  const slope = fx + fy < 1 ? b - a + (c - a) * 0.55 : d - c + (d - b) * 0.55;
  const crease = Math.min(fx, fy, 1 - fx, 1 - fy, Math.abs(1 - fx - fy));
  return slope * 12 + 23 * Math.exp(-crease * 65) * Math.sign(slope);
}
for (let y = 0; y < paperSize; y++) {
  for (let x = 0; x < paperSize; x++) {
    const u = x / paperSize;
    const v = y / paperSize;
    const grain = Math.sin(x * 52.53 + y * 127.1) * 4325.135;
    const shade =
      190 +
      folds(u, v, 6) +
      folds(u, v, 11) * 0.5 +
      25 * (grain - Math.floor(grain));
    const offset = stride * y + 1 + x * 4;
    paper.fill(clamp(shade, 0, 255), offset, offset + 3);
    paper[offset + 3] = 255;
  }
}
const header = Buffer.alloc(13);
header.writeUInt32BE(paperSize, 0);
header.writeUInt32BE(paperSize, 4);
header[8] = 8;
header[9] = 6;
writeFileSync(
  new URL('../public/assets/paper.png', import.meta.url),
  Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(filterRows(paper, paperSize))),
    chunk('IEND', Buffer.alloc(0)),
  ]),
);
