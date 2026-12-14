(() => {
  // ---- Install tabs, preselected for the visitor's system ----
  const tabs = [...document.querySelectorAll('[role="tab"]')];
  function select(tab, focus) {
    tabs.forEach(t => {
      const on = t === tab;
      t.setAttribute('aria-selected', on);
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
    });
    if (focus) tab.focus();
  }
  tabs.forEach((tab, i) => {
    tab.addEventListener('click', () => select(tab));
    tab.addEventListener('keydown', e => {
      const n = tabs.length;
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1 + n, Home: 0, End: n - 1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      select(tabs[next % n], true);
    });
  });

  const uad = navigator.userAgentData;
  const ua = navigator.userAgent || '';
  const platform = ((uad && uad.platform) || navigator.platform || '').toLowerCase();
  // iPadOS asks for desktop sites as a Mac, with a Mac's platform; only touch gives it away.
  const ipad = navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1;
  const mobile = ipad || /android|iphone|ipad|ipod/i.test(ua);
  let os = null;
  if (mobile) os = null;
  else if (platform.includes('mac') || /Mac OS X/.test(ua)) os = 'macos';
  else if (platform.includes('win') || /Windows/.test(ua)) os = 'windows';
  else if (platform.includes('linux') || /Linux|X11|CrOS/.test(ua)) os = 'linux';
  if (os) select(document.getElementById('tab-' + os));
  document.getElementById('device-note').hidden = !mobile;

  function useArm() {
    const archives = document.querySelector('#panel-' + os + ' .archives');
    archives.prepend(archives.lastElementChild);
  }
  // Chromium's user agent names x86_64 on every Linux PC, so the architecture comes from its
  // client hints; other browsers' user agents name it.
  const armInUserAgent = /aarch64|arm64/i.test(ua);
  if (os === 'windows' || os === 'linux') {
    if (uad && uad.getHighEntropyValues) {
      uad.getHighEntropyValues(['architecture', 'bitness']).then(v => {
        const arm = v.architecture ? v.architecture === 'arm' && v.bitness !== '32' : armInUserAgent;
        if (arm) useArm();
      }).catch(() => { if (armInUserAgent) useArm(); });
    } else if (armInUserAgent) {
      useArm();
    }
  }

  // The archives' names, as .github/workflows/release.yml's expected-files gives them. Each
  // architecture keeps its link when the matching archive moves to the front.
  const patterns = {
    'macos-universal': /^hotswap-.+-macos-universal\.tar\.gz$/,
    'linux-x86_64': /^hotswap-.+-linux-x86_64\.tar\.gz$/,
    'linux-aarch64': /^hotswap-.+-linux-aarch64\.tar\.gz$/,
    'windows-x64': /^hotswap-.+-windows-x64\.zip$/,
    'windows-arm64': /^hotswap-.+-windows-arm64\.zip$/,
  };
  fetch('https://api.github.com/repos/farhadzaidi/hotswap/releases/latest', {
    headers: { Accept: 'application/vnd.github+json' },
  })
    .then(response => response.ok ? response.json() : null)
    .then(release => {
      if (!Array.isArray(release?.assets)) return;
      for (const link of document.querySelectorAll('[data-asset]')) {
        const asset = release.assets.find(asset => patterns[link.dataset.asset].test(asset.name));
        if (asset?.browser_download_url) link.href = asset.browser_download_url;
      }
    })
    .catch(() => { /* The static links already point to the latest release. */ });

  // ---- Copy buttons ----
  const status = document.getElementById('status');
  document.querySelectorAll('[data-copy]').forEach(btn => {
    btn.addEventListener('click', async () => {
      const text = document.getElementById(btn.dataset.copy).textContent;
      let ok = false;
      try { await navigator.clipboard.writeText(text); ok = true; } catch (_) {
        const ta = document.createElement('textarea');
        ta.value = text; ta.setAttribute('readonly', ''); ta.style.position = 'fixed'; ta.style.opacity = '0';
        document.body.appendChild(ta); ta.select();
        try { ok = document.execCommand('copy'); } catch (_) {}
        ta.remove();
        btn.focus({ preventScroll: true });
      }
      status.textContent = ok ? 'Copied to the clipboard.' : "Couldn't copy. Select the command and copy it yourself.";
      if (!ok) return;
      btn.textContent = 'Copied';
      clearTimeout(btn._t);
      btn._t = setTimeout(() => btn.textContent = 'Copy', 1800);
    });
  });
})();
