// Emulator slots: the iframe is created only when the visitor asks for it.
for (const slot of document.querySelectorAll('[data-emu]')) {
  const start = () => {
    const frame = document.createElement('iframe');
    frame.src = slot.dataset.emu;
    frame.title = 'MiniLab 3 emulator';
    frame.allow = 'fullscreen';
    const fit = () => { frame.style.height = Math.round(slot.clientWidth * 220 / 355 + 96) + 'px'; };
    slot.replaceChildren(frame);
    fit();
    new ResizeObserver(fit).observe(slot);
  };
  slot.querySelector('button')?.addEventListener('click', start);
}
