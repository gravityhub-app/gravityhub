import React from 'react';
import ReactDOM from 'react-dom/client';
import { App } from './App';
import { TrayPopover } from './components/TrayPopover';
import './styles.css';

const isTrayView =
  typeof window !== 'undefined' &&
  new URLSearchParams(window.location.search).get('view') === 'tray';

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    {isTrayView ? <TrayPopover /> : <App />}
  </React.StrictMode>,
);
