export function initCoinTray(reduced, chime) {
  const tray = document.querySelector('.tray');
  const coins = [...tray.querySelectorAll('button')].map((element, i) => {
    element.style.setProperty('--n', i);
    return { element, x: 0, y: 0, vx: 0, vy: 0, angle: i * 11, held: false, i };
  });
  let width,
    height,
    size,
    frame = 0,
    last = 0,
    visible = false,
    initialized = false;
  function place(coin) {
    coin.element.style.transform =
      'translate(' +
      coin.x +
      'px,' +
      coin.y +
      'px) rotate(' +
      coin.angle +
      'deg)';
  }
  function layout() {
    width = tray.clientWidth;
    height = tray.clientHeight;
    size = coins[0].element.offsetWidth;
    coins.forEach((coin, i) => {
      coin.x = ((width - size) * (i + 0.5)) / coins.length;
      coin.y =
        height - size - (initialized || reduced.matches ? 0 : 32 + i * 12);
      coin.vx = coin.vy = 0;
      Object.assign(coin.element.style, {
        left: '0px',
        top: '0px',
        bottom: 'auto',
      });
      place(coin);
    });
    initialized = true;
    wake();
  }
  function wake() {
    if (visible && !frame && !reduced.matches) {
      last = performance.now();
      frame = requestAnimationFrame(step);
    }
  }
  function step(now) {
    frame = 0;
    if (!visible || reduced.matches) return;
    const t = Math.min((now - last) / 16.67, 2);
    last = now;
    for (const c of coins) {
      if (c.held) continue;
      c.vy += 0.5 * t;
      c.x += c.vx * t;
      c.y += c.vy * t;
      if (c.y >= height - size) {
        c.y = height - size;
        c.vy = c.vy > 1.5 ? -c.vy * 0.48 : 0;
        c.vx *= 0.96 ** t;
      }
      if (c.x < 0 || c.x > width - size) {
        c.x = Math.max(0, Math.min(width - size, c.x));
        c.vx *= -0.65;
      }
      if (c.y < 0) {
        c.y = 0;
        c.vy = Math.abs(c.vy) * 0.55;
      }
      c.angle += c.vx * t;
    }
    for (let i = 0; i < coins.length; i++)
      for (let j = i + 1; j < coins.length; j++) {
        const a = coins[i],
          b = coins[j],
          dx = b.x - a.x,
          dy = b.y - a.y;
        const distance = Math.hypot(dx, dy) || 0.001,
          overlap = size * 0.8 - distance;
        if (overlap <= 0) continue;
        const nx = dx / distance,
          ny = dy / distance;
        const push = Math.max(
          0,
          ((a.vx - b.vx) * nx + (a.vy - b.vy) * ny) * 0.7,
        );
        if (!a.held) {
          a.x -= nx * overlap * 0.5;
          a.y -= ny * overlap * 0.5;
          a.vx -= nx * push;
          a.vy -= ny * push;
        }
        if (!b.held) {
          b.x += nx * overlap * 0.5;
          b.y += ny * overlap * 0.5;
          b.vx += nx * push;
          b.vy += ny * push;
        }
      }
    coins.forEach(place);
    if (
      coins.some(
        (c) =>
          c.held ||
          Math.abs(c.vx) > 0.07 ||
          Math.abs(c.vy) > 0.07 ||
          c.y < height - size - 0.3,
      )
    )
      frame = requestAnimationFrame(step);
  }
  layout();
  new ResizeObserver(layout).observe(tray);
  let firstVisit = true;
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    if (visible && firstVisit && !reduced.matches) {
      firstVisit = false;
      coins.forEach((c, i) => {
        c.y = -size - i * 7;
        c.vx = (i % 2 ? 1 : -1) * 2.2;
      });
    }
    wake();
  }).observe(tray);
  reduced.addEventListener('change', layout);
  coins.forEach((c) => {
    let px, py, moved;
    c.element.addEventListener('pointerdown', (e) => {
      if (reduced.matches) return;
      c.held = true;
      px = e.clientX;
      py = e.clientY;
      moved = false;
      c.element.setPointerCapture(e.pointerId);
      c.vx = c.vy = 0;
    });
    c.element.addEventListener('pointermove', (e) => {
      if (!c.held) return;
      const dx = e.clientX - px,
        dy = e.clientY - py;
      moved ||= Math.abs(dx) + Math.abs(dy) > 2;
      c.x = Math.max(0, Math.min(width - size, c.x + dx));
      c.y = Math.max(0, Math.min(height - size, c.y + dy));
      c.vx = Math.max(-15, Math.min(15, dx));
      c.vy = Math.max(-15, Math.min(15, dy));
      c.angle += dx;
      px = e.clientX;
      py = e.clientY;
      place(c);
      wake();
    });
    function release() {
      c.held = false;
      wake();
    }
    c.element.addEventListener('pointerup', release);
    c.element.addEventListener('pointercancel', release);
    c.element.addEventListener('click', (e) => {
      if (!moved || e.detail === 0) {
        c.vy = -10;
        c.vx = (c.i % 2 ? 1 : -1) * 4;
        chime(420 + c.i * 24);
        wake();
      }
      moved = false;
    });
  });
}
