import { networks } from '../data/catalog.js';
import { initCoinTray } from './tray.js';
import { initHero } from './hero.js';

const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const menu = document.querySelector('.menu');
const handle = menu.querySelector('summary');
const menuLabel = handle.querySelector('span');
let startY,
  pulled = false;
handle.addEventListener('pointerdown', (e) => {
  startY = e.clientY;
  pulled = false;
  handle.setPointerCapture(e.pointerId);
});
handle.addEventListener('pointermove', (e) => {
  if (startY === undefined) return;
  const distance = Math.max(0, e.clientY - startY);
  pulled ||= distance > 22;
  handle.style.setProperty('--pull', Math.min(30, distance * 0.55) + 'px');
});
function release() {
  startY = undefined;
  handle.style.removeProperty('--pull');
}
handle.addEventListener('pointerup', release);
handle.addEventListener('pointercancel', () => {
  pulled = false;
  release();
});
handle.addEventListener('click', (e) => {
  if (pulled) {
    e.preventDefault();
    menu.open = true;
    pulled = false;
  }
});
const background = [
  document.querySelector('main'),
  document.querySelector('footer'),
  document.querySelector('.corner'),
  document.querySelector('.sound'),
  document.querySelector('.skip'),
];
menu.addEventListener('toggle', () => {
  menuLabel.textContent = menu.open ? 'Close' : 'Pull menu';
  handle.setAttribute(
    'aria-label',
    menu.open ? 'Close navigation' : 'Open navigation',
  );
  document.documentElement.style.overflow = menu.open ? 'hidden' : '';
  background.forEach((el) => (el.inert = menu.open));
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && menu.open) {
    menu.open = false;
    handle.focus();
  }
});

const sound = document.querySelector('.sound');
let audio;
let audible = false;
function chime(hz = 440) {
  if (!audible || audio?.state !== 'running') return;
  const tone = audio.createOscillator();
  const gain = audio.createGain();
  tone.frequency.setValueAtTime(hz, audio.currentTime);
  tone.frequency.exponentialRampToValueAtTime(
    hz * 0.72,
    audio.currentTime + 0.1,
  );
  gain.gain.setValueAtTime(0.045, audio.currentTime);
  gain.gain.exponentialRampToValueAtTime(0.0001, audio.currentTime + 0.14);
  tone.connect(gain).connect(audio.destination);
  tone.start();
  tone.stop(audio.currentTime + 0.15);
}
if (window.AudioContext) {
  sound.hidden = false;
  sound.addEventListener('click', async () => {
    audio ??= new AudioContext();
    await audio.resume();
    audible = !audible;
    sound.textContent = audible ? 'Sound on' : 'Sound off';
    sound.setAttribute('aria-pressed', String(audible));
    chime(550);
  });
}
initHero(reduced);
initCoinTray(reduced, chime);

const picker = document.querySelector('.picker');
if (picker) {
  const choices = [...picker.querySelectorAll('[data-choice]')];
  const art = picker.querySelector('.specimen img');
  let index = 0,
    rotation = 0;
  choices[0].setAttribute('aria-current', 'true');
  function select(proposed) {
    const n = networks.length;
    const next = (proposed + n) % n;
    if (next === index) return;
    const data = networks[next];
    const shortest = ((next - index + n * 1.5) % n) - n / 2;
    rotation -= shortest * 60;
    choices[index].removeAttribute('aria-current');
    choices[next].setAttribute('aria-current', 'true');
    picker.style.setProperty('--sweep', rotation + 'deg');
    const old = networks[index].color;
    picker.style.setProperty('--old', old);
    picker.style.setProperty('--field', data.color);
    picker.classList.remove('wiping');
    void picker.offsetWidth;
    if (!reduced.matches) picker.classList.add('wiping');
    picker.querySelector('#pick-name').textContent = data.name;
    picker.querySelector('#pick-status').textContent = data.status;
    picker.querySelector('#pick-copy').textContent = data.summary;
    picker.querySelector('.ticket').href = '/networks/' + data.slug + '/';
    art.src = '/assets/' + data.coin + '.png';
    if (!reduced.matches) {
      art.animate(
        [
          {
            transform:
              'perspective(600px) rotateY(65deg) rotate(-14deg) scale(.7)',
          },
          { transform: 'none' },
        ],
        { duration: 600, easing: 'cubic-bezier(.16,1,.3,1)' },
      );
      picker.querySelector('h2').animate(
        [
          { transform: 'translateY(.2em)', opacity: 0.35 },
          { transform: 'none', opacity: 1 },
        ],
        { duration: 350 },
      );
    }
    index = next;
    chime(380 + index * 45);
  }
  picker.addEventListener('animationend', (e) => {
    if (e.animationName === 'curtain') picker.classList.remove('wiping');
  });
  choices.forEach((choice, i) =>
    choice.addEventListener('click', (e) => {
      if (e.metaKey || e.ctrlKey || e.shiftKey) return;
      e.preventDefault();
      select(i);
    }),
  );
  picker
    .querySelectorAll('[data-step]')
    .forEach((b) =>
      b.addEventListener('click', () => select(index + Number(b.dataset.step))),
    );
  picker.addEventListener('keydown', (e) => {
    if (!['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
    e.preventDefault();
    select(index + (e.key === 'ArrowRight' ? 1 : -1));
    choices[index].focus();
  });
  let swipe;
  const dial = picker.querySelector('.specimen');
  dial.addEventListener('pointerdown', (e) => {
    swipe = e.clientX;
    dial.setPointerCapture(e.pointerId);
  });
  dial.addEventListener('pointerup', (e) => {
    if (swipe !== undefined && Math.abs(e.clientX - swipe) > 24)
      select(index + (e.clientX < swipe ? 1 : -1));
    swipe = undefined;
  });
  dial.addEventListener('pointercancel', () => (swipe = undefined));
}

document.querySelectorAll('[data-filter]').forEach((button) =>
  button.addEventListener('click', () => {
    const value = button.dataset.filter;
    document
      .querySelectorAll('[data-filter]')
      .forEach((b) => b.setAttribute('aria-pressed', String(b === button)));
    document
      .querySelectorAll('[data-category]')
      .forEach(
        (note) =>
          (note.hidden = value !== 'All' && note.dataset.category !== value),
      );
  }),
);
const copy = document.querySelector('.copy-button');
if (copy) {
  copy.hidden = false;
  copy.addEventListener('click', async () => {
    const command = document.querySelector('#demo-command');
    const status = document.querySelector('.copy-status');
    try {
      await navigator.clipboard.writeText(command.textContent);
      status.textContent = 'Commands copied.';
    } catch {
      const range = document.createRange();
      range.selectNodeContents(command);
      const selection = getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      status.textContent = 'Commands selected. Use your copy shortcut.';
    }
  });
}
const arrival = new IntersectionObserver(
  (entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      entry.target.classList.add('seen');
      arrival.unobserve(entry.target);
    }
  },
  { threshold: 0.18 },
);
document
  .querySelectorAll('.purpose-row,.journal-entry')
  .forEach((row) => arrival.observe(row));
