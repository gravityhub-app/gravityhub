import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { isTauriRuntime } from '../api';

type ResizeDir =
  | 'North'
  | 'South'
  | 'East'
  | 'West'
  | 'NorthEast'
  | 'NorthWest'
  | 'SouthEast'
  | 'SouthWest';

const HANDLES: { dir: ResizeDir; className: string }[] = [
  { dir: 'North', className: 'resize-edge resize-n' },
  { dir: 'South', className: 'resize-edge resize-s' },
  { dir: 'West', className: 'resize-edge resize-w' },
  { dir: 'East', className: 'resize-edge resize-e' },
  { dir: 'NorthWest', className: 'resize-corner resize-nw' },
  { dir: 'NorthEast', className: 'resize-corner resize-ne' },
  { dir: 'SouthWest', className: 'resize-corner resize-sw' },
  { dir: 'SouthEast', className: 'resize-corner resize-se' },
];

export function WindowResizeHandles() {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    const win = getCurrentWindow();
    win.isMaximized().then(setMaximized).catch(() => {});
    const unlistenPromise = win.onResized(() => {
      win.isMaximized().then(setMaximized).catch(() => {});
    });
    return () => {
      unlistenPromise.then((u) => u()).catch(() => {});
    };
  }, []);

  // Hide resize hit-zones when maximized so Fitts's Law corner clicks (e.g. Close) never misfire
  if (maximized) return null;

  const startResize = (dir: ResizeDir) => (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    if (isTauriRuntime()) {
      getCurrentWindow().startResizeDragging(dir).catch(() => {});
    }
  };

  return (
    <>
      {HANDLES.map((h) => (
        <div
          key={h.dir}
          className={h.className}
          data-resize-dir={h.dir}
          onMouseDown={startResize(h.dir)}
        />
      ))}
    </>
  );
}
