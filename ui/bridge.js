// Electron-shaped API on top of Tauri, so the old UI code runs unchanged.
(() => {
    const { invoke } = window.__TAURI__.core;
    const { listen } = window.__TAURI__.event;
    const env = window.__STARLINK__; // injected by the Rust side before this page loads

    // http:// goes through the Rust "proxy" protocol: macOS WebKit blocks it from the app's secure origin
    const proxyBase = window.__TAURI__.core.convertFileSrc('', 'proxy');
    const proxied = u => typeof u === 'string' && u.startsWith('http://') && !u.startsWith(proxyBase)
        ? `${proxyBase}?u=${encodeURIComponent(u)}` : u;
    const nativeFetch = window.fetch.bind(window);
    window.fetch = (u, o) => nativeFetch(proxied(u), o);
    const fixImg = el => {
        if (el.tagName === 'IMG' && proxied(el.getAttribute('src')) !== el.getAttribute('src')) el.src = proxied(el.getAttribute('src'));
    };
    new MutationObserver(ms => ms.forEach(m => {
        if (m.type === 'attributes') return fixImg(m.target);
        m.addedNodes.forEach(n => n.nodeType === 1 && [n, ...n.querySelectorAll('img')].forEach(fixImg));
    })).observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeFilter: ['src'] });

    // sends wait for listeners to register, or a fast reply event could arrive before anyone listens
    const listeners = [];

    window.starlink = {
        launcherPath: env.launcherPath,
        os: { totalmem: () => env.totalMem },
        ipcRenderer: {
            on: (channel, cb) => listeners.push(listen(channel, e => cb(null, e.payload))),
            send: async (channel, arg) => {
                await Promise.all(listeners);
                return invoke('ipc', { channel, arg: arg ?? null }).catch(console.error);
            },
        },
        shell: {
            openExternal: url => invoke('open_url', { url }),
            openPath: path => invoke('open_path', { path }),
        },
        MinecraftServerListPing: {
            ping: (_protocol, ip, port, timeout) => invoke('ping', { ip, port, timeout }),
        },
    };
})();
