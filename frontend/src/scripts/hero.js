export function initHero(reduced) {
  const opening = document.querySelector('.opening');
  if (!opening) return;
  const carrier = opening.querySelector('.traveller');
  const coin = carrier.querySelector('img');
  const title = opening.querySelector('h1');
  const frames = new Map();
  let pointer = 0,
    frame = 0;
  function paint() {
    frame = 0;
    const progress = reduced.matches
      ? 0
      : Math.min(
          1,
          Math.max(
            0,
            -opening.getBoundingClientRect().top / (opening.offsetHeight * 0.7),
          ),
        );
    const width = opening.clientWidth;
    carrier.style.setProperty(
      '--dx',
      Math.sin(progress * Math.PI * 1.52) * width * 0.28 + 'px',
    );
    carrier.style.setProperty(
      '--dy',
      progress * opening.offsetHeight * 0.42 + 'px',
    );
    carrier.style.setProperty('--roll', -11 + progress * 242 + 'deg');
    carrier.style.opacity = String(
      Math.min(1, Math.max(0, (0.84 - progress) / 0.18)),
    );
    title.style.transform = 'translateY(' + Math.round(progress * -65) + 'px)';
    opening.style.setProperty('--parallax', -progress * 48 + 'px');
    if (reduced.matches) {
      coin.src = '/assets/ether.png';
      return;
    }
    const position = Math.round(
      12 + 11 * Math.sin(0.65 + progress * Math.PI * 2.6 + pointer * 0.58),
    );
    if (!frames.has(position)) {
      const image = new Image();
      frames.set(position, image);
      image.onload = queue;
      image.src = '/assets/turn/' + position + '.png';
    }
    const ready = frames.get(position);
    if (ready.complete && ready.naturalWidth && coin.src !== ready.src)
      coin.src = ready.src;
  }
  function queue() {
    if (!frame) frame = requestAnimationFrame(paint);
  }
  opening.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'mouse') {
      pointer = (e.clientX / opening.clientWidth) * 2 - 1;
      queue();
    }
  });
  opening.addEventListener('pointerleave', () => {
    pointer = 0;
    queue();
  });
  window.addEventListener('scroll', queue, { passive: true });
  window.addEventListener('resize', queue);
  reduced.addEventListener('change', queue);
  queue();
}
