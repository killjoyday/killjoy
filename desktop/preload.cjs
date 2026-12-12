const { contextBridge, ipcRenderer } = require('electron');
contextBridge.exposeInMainWorld('desktop', {
  platform: process.platform,
  state: (index) => ipcRenderer.invoke('state', index),
  remove: () => ipcRenderer.invoke('remove'),
  onScreen: (callback) => {
    ipcRenderer.on('screen', (_, name) => callback(name));
  },
  connect: () => ipcRenderer.invoke('connect'),
  start: () => ipcRenderer.invoke('start'),
  permissions: () => ipcRenderer.invoke('permissions'),
  returnTo: () => ipcRenderer.invoke('returnTo'),
  details: () => ipcRenderer.invoke('details'),
  showCLI: () => ipcRenderer.invoke('cli'),
});
