// Phones (responsive.css, <= 640px): the menu rail is a drawer opened with the button in the top bar.
// It closes when a menu is picked, on the backdrop, with Escape, and when the window grows past phone width.
const body = document.body;
const button = document.getElementById('btn-nav');
const rail = document.getElementById('rail');

function setOpen(open) {
  body.classList.toggle('nav-open', open);
  button?.setAttribute('aria-expanded', String(open));
  if (open) rail?.querySelector('.view-tab.active, .view-tab')?.focus({ preventScroll: true });
}

button?.addEventListener('click', () => setOpen(!body.classList.contains('nav-open')));
document.getElementById('nav-backdrop')?.addEventListener('click', () => setOpen(false));
rail?.addEventListener('click', (e) => {
  if (e.target.closest('.view-tab')) setOpen(false);
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && body.classList.contains('nav-open')) setOpen(false);
});
matchMedia('(min-width: 641px)').addEventListener('change', (m) => m.matches && setOpen(false));

// Wider screens: the rail's menu list scrolls, which would clip the CSS tooltips, so the name of the menu under the
// pointer (or focused) floats beside the rail instead. The opened menu is scrolled into view.
const views = document.getElementById('views');
const wide = matchMedia('(min-width: 641px)');
const tip = document.createElement('div');
tip.className = 'rail-tip';
tip.hidden = true;
tip.setAttribute('aria-hidden', 'true');
document.body.append(tip);
function showTip(tab) {
  if (!wide.matches || !tab?.dataset.title) return hideTip();
  const r = tab.getBoundingClientRect();
  const box = views.getBoundingClientRect();
  // a tab scrolled half out of the list gets no tooltip
  if (r.bottom < box.top + 4 || r.top > box.bottom - 4) return hideTip();
  tip.textContent = tab.dataset.title;
  tip.style.left = `${(rail?.getBoundingClientRect().right ?? r.right) + 10}px`;
  tip.style.top = `${r.top + r.height / 2}px`;
  tip.hidden = false;
}
function hideTip() {
  tip.hidden = true;
}
views?.addEventListener('pointerover', (e) => showTip(e.target.closest('.view-tab')));
views?.addEventListener('pointerleave', hideTip);
views?.addEventListener('focusin', (e) => e.target.matches(':focus-visible') && showTip(e.target.closest('.view-tab')));
views?.addEventListener('focusout', hideTip);
views?.addEventListener('scroll', hideTip, { passive: true });
views?.addEventListener('click', hideTip);
function revealActive() {
  const active = views?.querySelector('.view-tab.active');
  if (!active || !wide.matches) return;
  const r = active.getBoundingClientRect();
  const box = views.getBoundingClientRect();
  if (r.top < box.top || r.bottom > box.bottom) active.scrollIntoView({ block: 'nearest' });
}
// only a menu becoming the opened one (not the list's own fade classes, nor scrolling by hand)
if (views) new MutationObserver((list) => list.some((m) => m.target !== views && m.target.classList?.contains('active')) && revealActive()).observe(views, { subtree: true, attributeFilter: ['class'] });
addEventListener('resize', revealActive);
function markEdges() {
  if (!views) return;
  const more = wide.matches && views.scrollHeight > views.clientHeight + 1;
  views.classList.toggle('more-above', more && views.scrollTop > 2);
  views.classList.toggle('more-below', more && views.scrollTop + views.clientHeight < views.scrollHeight - 2);
}
views?.addEventListener('scroll', markEdges, { passive: true });
addEventListener('resize', markEdges);
wide.addEventListener('change', markEdges);
if (views) new ResizeObserver(markEdges).observe(views);
markEdges();
