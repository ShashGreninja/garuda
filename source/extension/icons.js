/* One icon set, drawn as an SVG sprite and used with <use href="#name">. Stroke icons on a 24 grid. */
(function () {
    const S = 'fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"';
    const I = {
        sidebar: '<path d="M5 4h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM9 4v16"/>',
        plus: '<path d="M12 5v14M5 12h14"/>',
        search: '<circle cx="11" cy="11" r="6.5"/><path d="M20 20l-4.2-4.2"/>',
        pin: '<path d="M9 4h6M10 4v6l-3 4h10l-3-4V4M12 14v7"/>',
        dots: '<path d="M5 12h.01M12 12h.01M19 12h.01" stroke-width="3"/>',
        sun: '<circle cx="12" cy="12" r="4"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6L7 7M17 17l1.4 1.4M5.6 18.4L7 17M17 7l1.4-1.4"/>',
        moon: '<path d="M20.5 13.5A8.5 8.5 0 1 1 10.5 3.5a7 7 0 0 0 10 10z"/>',
        sliders: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
        wallet: '<path d="M4 7a2 2 0 0 1 2-2h11v3"/><path d="M4 7v10a2 2 0 0 0 2 2h13a1 1 0 0 0 1-1V9a1 1 0 0 0-1-1H6a2 2 0 0 1-2-1z"/><path d="M16 13.5h.01" stroke-width="2.4"/>',
        send: '<path d="M12 19V5M6 11l6-6 6 6"/>',
        clip: '<path d="M21 12.5l-8.6 8.6a5 5 0 0 1-7.1-7.1l9-9a3.3 3.3 0 0 1 4.7 4.7l-9 9a1.7 1.7 0 0 1-2.4-2.4l8.2-8.2"/>',
        copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h8"/>',
        check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
        retry: '<path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7"/>',
        trash: '<path d="M4 7h16M10 11v6M14 11v6M6 7l1 12h10l1-12M9 7V4h6v3"/>',
        edit: '<path d="M4 20h4L19 9l-4-4L4 16v4zM13.5 6.5l4 4"/>',
        chevdown: '<path d="M6 9l6 6 6-6"/>',
        right: '<path d="M9 6l6 6-6 6"/>',
        close: '<path d="M6 6l12 12M18 6L6 18"/>',
        shield: '<path d="M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6l7-3z"/><path d="M9 12l2 2 4-4"/>',
        doc: '<path d="M7 3h7l5 5v13H7zM14 3v5h5M10 13h6M10 17h6"/>',
        history: '<path d="M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5M12 7v5l3 2"/>',
        arrowdown: '<path d="M12 5v14M6 13l6 6 6-6"/>',
        external: '<path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>',
        expand: '<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>',
        spark: '<path d="M12 4l1.8 5.2L19 11l-5.2 1.8L12 18l-1.8-5.2L5 11l5.2-1.8z"/>',
        send2: '<path d="M4 12l16-8-6 16-3-7z"/>',
        clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
        lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
    };
    let svg = '<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0" class="sprite" aria-hidden="true"><defs>' +
        '<linearGradient id="lg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#a99cf0"/><stop offset="1" stop-color="#5b49c9"/></linearGradient></defs>';
    for (const [k, v] of Object.entries(I)) svg += `<symbol id="${k}" viewBox="0 0 24 24" ${S}>${v}</symbol>`;
    // The product mark: a faceted diamond on a lavender tile.
    svg += '<symbol id="logo" viewBox="0 0 24 24"><rect width="24" height="24" rx="7" fill="url(#lg)"/>' +
        '<path d="M12 4.5l5.6 7.5-5.6 7.5L6.4 12z" fill="#fff" fill-opacity=".9"/>' +
        '<path d="M12 4.5l5.6 7.5-5.6 2.6L6.4 12z" fill="#fff" fill-opacity=".38"/></symbol></svg>';
    const doc = new DOMParser().parseFromString(svg, "image/svg+xml");
    document.body.prepend(document.importNode(doc.documentElement, true));
})();
