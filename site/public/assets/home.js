(function () {
  var q = new URLSearchParams(location.search);
  // Headline candidates for comparison: ?h=1|2|3 (1 is the default).
  var lines = {
    1: 'Your agent needs a human. Take over from your phone.',
    2: 'Your agent hit a login. Finish it from your phone.',
    3: 'Your agent got stuck. Its window comes to your phone.'
  };
  var h = lines[q.get('h')];
  if (h) document.getElementById('h').textContent = h;

  // On an iPhone the Mac download can wait: lead with the App Store.
  if (/iPhone|iPod/.test(navigator.userAgent)) {
    var mac = document.getElementById('get-mac');
    var phone = document.getElementById('get-iphone');
    if (mac && phone) {
      mac.parentNode.insertBefore(phone, mac);
      phone.classList.remove('btn-secondary');
      mac.classList.add('btn-secondary');
    }
  }

  // Each loop (the hero, and the code story further down) exists in four variants (desktop
  // 2400×1000 and portrait 1080×1350, light and dark, so the video's background equals the page's)
  // as H.264 and VP9. Sources are chosen here rather than with <source media>, so the browser
  // fetches exactly one file; without script the picture stands in. With reduced motion nothing
  // plays and the poster shows the key moment. The hero starts at once; a loop further down loads
  // when it comes near the viewport and plays only while it's visible.
  // index.html shows the same posters before this runs: keep names, breakpoint and version the same there.
  // Bumped with every re-render so caches don't serve the previous loop.
  var version = '?v=4';
  var mobile = matchMedia('(max-width: 700px)');
  var dark = matchMedia('(prefers-color-scheme: dark)');
  var still = matchMedia('(prefers-reduced-motion: reduce)');
  var t = parseFloat(q.get('t'));

  function loop(v) {
    var story = v.getAttribute('data-loop');
    var eager = story === 'hero';
    var near = eager;
    var visible = eager;
    var current = '';

    function apply() {
      var name = story + '-' + (mobile.matches ? 'mobile' : 'desktop') + '-' + (dark.matches ? 'dark' : 'light');
      var base = '/media/' + name;
      v.poster = base + (still.matches ? '-still' : '') + '.webp' + version;
      var key = name + (still.matches ? '-still' : '') + (near ? '' : '-far');
      if (key === current) return;
      current = key;
      while (v.firstChild) v.removeChild(v.firstChild);
      if (still.matches || !near) {
        v.removeAttribute('autoplay');
        v.pause();
        v.load();
        return;
      }
      if (eager) v.setAttribute('autoplay', '');
      // H.264 first: Safari on iOS also claims WebM, then fails on some VP9 files and never falls
      // back, leaving a black box. Everything that supports this page plays the MP4.
      add(base + '.mp4' + version, 'video/mp4');
      add(base + '.webm' + version, 'video/webm').addEventListener('error', function () {
        // Nothing played: keep the frame visible instead of an empty box.
        v.removeAttribute('autoplay');
        v.load();
      });
      v.load();
      play();
    }
    function play() {
      if (!visible || still.matches || !near) return;
      var p = v.play();
      if (p && p.catch) p.catch(function () {});
    }
    function add(src, type) {
      var s = document.createElement('source');
      s.src = src;
      s.type = type;
      v.appendChild(s);
      return s;
    }
    [mobile, dark, still].forEach(function (m) { m.addEventListener('change', apply); });
    if (!eager && 'IntersectionObserver' in window) {
      new IntersectionObserver(function (entries) {
        if (entries[0].isIntersecting && !near) { near = true; apply(); }
      }, { rootMargin: '600px 0px' }).observe(v);
      new IntersectionObserver(function (entries) {
        visible = entries[0].isIntersecting;
        if (visible) play(); else v.pause();
      }, { threshold: 0.25 }).observe(v);
    } else {
      near = visible = true;
    }
    apply();

    // ?t=<seconds>: let the loop play to that moment and hold it there (for screenshots). Played, not
    // sought: servers without range requests (wrangler dev) make the file unseekable.
    if (!isNaN(t)) {
      v.removeAttribute('loop');
      v.addEventListener('timeupdate', function () { if (v.currentTime >= t) v.pause(); });
    }
  }

  Array.prototype.forEach.call(document.querySelectorAll('video[data-loop]'), loop);
})();
