const a = navigator.userAgent;
// The GitHub button stays in place until the downloads are available.
function platform() {
  if (/android/i.test(a)) return 'android';
  if (/iphone|ipad/i.test(a) || (/mac/i.test(a) && navigator.maxTouchPoints > 1)) return 'ios';
  if (/mac/i.test(a)) return 'mac';
  if (/windows/i.test(a)) return 'windows';
  if (/steam/i.test(a)) return 'deck';
  if (/linux/i.test(a)) return 'linux';
  return '';
}
const own = platform();
const main = document.getElementById('main');
const matches = document.querySelectorAll(`.gets li[data-for="${own}"]`);
for (const row of matches) row.classList.add('own');
if (main && matches.length) {
  const row = matches[0];
  const choice = row.querySelector('.choose');
  const labels = { mac: 'Download for Mac', windows: 'Download for Windows',
    deck: 'Download for Steam Deck', linux: 'Get Laminar for Linux',
    ios: 'Get it on the App Store', android: 'Join the open beta' };
  main.href = own === 'linux' || own === 'android' ? `#${own}` : choice.getAttribute('href');
  main.textContent = labels[own] || choice.textContent;
  main.prepend(row.querySelector('svg').cloneNode(true));
  if (own === 'android') {
    document.querySelector('.act .free').textContent = 'Join the testers’ group, then get the app from Google Play.';
  }
}

// The hero already has a still in each device. Keep that still for reduced motion.
const motion = matchMedia('(prefers-reduced-motion: reduce)');
const visible = new Set();
const tap = document.querySelector('.tap');
const [mac, phone] = tap.querySelectorAll('video');
// The first frames without the prompt are 548 on the Mac and 479 on the phone, at 60 fps.
const offset = (548 - 479) / 60;

let frame;
function sync() {
  if (!mac.seeking && !phone.seeking && Math.abs(mac.currentTime - phone.currentTime - offset) > .06) {
    mac.currentTime = Math.min(phone.currentTime + offset, mac.duration);
  }
  frame = requestAnimationFrame(sync);
}

async function playPair() {
  // Neither recording is requested until the whole scene comes into view.
  if (!mac.hasAttribute('src')) {
    for (const video of [mac, phone]) video.src = video.dataset.src;
    mac.currentTime = offset;
  }
  try {
    await Promise.all([mac.play(), phone.play()]);
    if (mac.paused || phone.paused) return;
    tap.classList.add('playing');
    cancelAnimationFrame(frame);
    sync();
  } catch {
    stopPair();
  }
}
function stopPair() {
  cancelAnimationFrame(frame);
  mac.pause();
  phone.pause();
  tap.classList.remove('playing');
}
mac.addEventListener('ended', () => {
  mac.currentTime = offset;
  phone.currentTime = 0;
  if (visible.has(tap) && !motion.matches && !document.hidden) playPair();
});

function update(item) {
  const play = visible.has(item) && !motion.matches && !document.hidden;
  if (item === tap) return play ? playPair() : stopPair();
  if (play) {
    if (!item.hasAttribute('src')) item.src = item.dataset.src;
    item.play().catch(() => {});
  } else {
    item.pause();
    // Restore the demo poster if reduced motion was switched on mid-video.
    if (motion.matches && item.poster && item.hasAttribute('src')) {
      item.removeAttribute('src');
      item.load();
    }
  }
}
const observer = new IntersectionObserver(entries => {
  for (const entry of entries) {
    if (entry.intersectionRatio >= .2) visible.add(entry.target);
    else visible.delete(entry.target);
    update(entry.target);
  }
}, { threshold: .2 });
observer.observe(tap);
const videos = document.querySelectorAll('.stage video, .demos video, .desktop video');
for (const video of videos) observer.observe(video);
motion.addEventListener('change', () => {
  videos.forEach(update);
  update(tap);
});
document.addEventListener('visibilitychange', () => visible.forEach(update));
