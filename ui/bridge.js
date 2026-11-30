// Electron-shaped API on top of Tauri, so the old UI code runs unchanged.
(() => {
    const { invoke } = window.__TAURI__.core;
    const { listen } = window.__TAURI__.event;
    const env = window.__STARLINK__; // injected by the Rust side before this page loads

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
