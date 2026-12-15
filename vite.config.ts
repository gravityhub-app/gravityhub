import { defineConfig, loadEnv } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), '');
  const enableGateway = process.env.VITE_ENABLE_GATEWAY ?? env.VITE_ENABLE_GATEWAY ?? 'false'; 

  return {
    plugins: [react()],
    clearScreen: false,
    define: {
      'import.meta.env.VITE_ENABLE_GATEWAY': JSON.stringify(enableGateway),
    },
    server: {
      port: 1420,
      strictPort: true,
      host: '127.0.0.1',
    },
  };
});
