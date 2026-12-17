import React, { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';
import { EXACT_EN, PHRASE_EN, REGEX_EN } from './locales/enDict';

export type Locale = 'zh' | 'en';

const STORAGE_KEY = 'gravityhub-locale';
const CN_CHAR_RE = /[\u4E00-\u9FFF]/;
const TRACKED_ATTRS = ['title', 'placeholder', 'aria-label'] as const;
type TrackedAttr = (typeof TRACKED_ATTRS)[number];

export function detectInitialLocale(): Locale {
  if (typeof window !== 'undefined') {
    try {
      const q = new URLSearchParams(window.location.search).get('lang');
      if (q === 'en' || q === 'zh') return q;
    } catch {
      // ignore URL parse error
    }
    try {
      const saved = window.localStorage.getItem(STORAGE_KEY);
      if (saved === 'en' || saved === 'zh') return saved;
    } catch {
      // ignore storage error
    }
    const nav = (window.navigator?.language || '').toLowerCase();
    if (nav && !nav.startsWith('zh')) {
      return 'en';
    }
  }
  return 'zh';
}

export function translateZhToEn(raw: string): string {
  if (!raw || !CN_CHAR_RE.test(raw)) return raw;
  const leadMatch = raw.match(/^\s*/);
  const trailMatch = raw.match(/\s*$/);
  const lead = leadMatch ? leadMatch[0] : '';
  const trail = trailMatch ? trailMatch[0] : '';
  const core = raw.slice(lead.length, raw.length - trail.length);
  if (!core) return raw;

  const exact = EXACT_EN[core];
  if (exact !== undefined) {
    return `${lead}${exact}${trail}`;
  }

  for (const [re, formatter] of REGEX_EN) {
    const m = core.match(re);
    if (m) {
      return `${lead}${formatter(...m)}${trail}`;
    }
  }

  let out = core;
  for (const [cn, en] of PHRASE_EN) {
    if (out.includes(cn)) {
      out = out.split(cn).join(en);
    }
  }

  // Punctuation tidy-up when translated into English
  if (out !== core) {
    out = out
      .replace(/：/g, ': ')
      .replace(/，/g, ', ')
      .replace(/、/g, ', ')
      .replace(/（/g, ' (')
      .replace(/）/g, ') ')
      .replace(/「/g, '"')
      .replace(/」/g, '"')
      .replace(/\s{2,}/g, ' ')
      .trim();
    return `${lead}${out}${trail}`;
  }

  return raw;
}

interface I18nContextValue {
  locale: Locale;
  setLocale: (next: Locale) => void;
  toggleLocale: () => void;
  t: (zhText: string, enText?: string) => string;
}

const I18nContext = createContext<I18nContextValue>({
  locale: 'zh',
  setLocale: () => {},
  toggleLocale: () => {},
  t: (zhText) => zhText,
});

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}

const origTextMap = new WeakMap<Text, string>();
const lastWrittenEnTextMap = new WeakMap<Text, string>();
const origAttrMap = new WeakMap<Element, Partial<Record<TrackedAttr, string>>>();
const lastWrittenEnAttrMap = new WeakMap<Element, Partial<Record<TrackedAttr, string>>>();

function shouldSkipTextNode(node: Text): boolean {
  const parent = node.parentElement;
  if (!parent) return true;
  const tag = parent.tagName;
  if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEXTAREA') return true;
  // Preserve explicit email / raw code / preformatted JSON blocks when they contain no Chinese anyway;
  // if a <code> or <pre> legitimately holds UI Chinese text, let dictionary handle it safely.
  if (parent.closest('[data-no-i18n="true"]')) return true;
  return false;
}

function syncTextNode(node: Text, locale: Locale): void {
  if (shouldSkipTextNode(node)) return;
  const cur = node.nodeValue ?? '';
  if (locale === 'en') {
    if (CN_CHAR_RE.test(cur)) {
      origTextMap.set(node, cur);
      const translated = translateZhToEn(cur);
      if (translated !== cur) {
        lastWrittenEnTextMap.set(node, translated);
        node.nodeValue = translated;
      }
    } else if (origTextMap.has(node) && lastWrittenEnTextMap.get(node) !== cur) {
      // React re-rendered non-Chinese text cleanly; drop stale original
      origTextMap.delete(node);
      lastWrittenEnTextMap.delete(node);
    }
  } else {
    const orig = origTextMap.get(node);
    if (orig !== undefined && lastWrittenEnTextMap.get(node) === cur && cur !== orig) {
      node.nodeValue = orig;
    }
  }
}

function syncElementAttrs(el: Element, locale: Locale): void {
  if (el.closest('[data-no-i18n="true"]')) return;
  for (const attr of TRACKED_ATTRS) {
    const cur = el.getAttribute(attr);
    if (cur === null) continue;
    let map = origAttrMap.get(el);
    let lastMap = lastWrittenEnAttrMap.get(el);
    if (locale === 'en') {
      if (CN_CHAR_RE.test(cur)) {
        if (!map) {
          map = {};
          origAttrMap.set(el, map);
        }
        map[attr] = cur;
        const translated = translateZhToEn(cur);
        if (translated !== cur) {
          if (!lastMap) {
            lastMap = {};
            lastWrittenEnAttrMap.set(el, lastMap);
          }
          lastMap[attr] = translated;
          el.setAttribute(attr, translated);
        }
      } else if (map && map[attr] !== undefined && lastMap?.[attr] !== cur) {
        delete map[attr];
        if (lastMap) delete lastMap[attr];
      }
    } else if (map && map[attr] !== undefined && lastMap?.[attr] === cur && cur !== map[attr]) {
      el.setAttribute(attr, map[attr]!);
    }
  }
}

function applyTranslationTree(root: Node, locale: Locale): void {
  if (root.nodeType === Node.TEXT_NODE) {
    syncTextNode(root as Text, locale);
    return;
  }
  if (root.nodeType === Node.ELEMENT_NODE) {
    syncElementAttrs(root as Element, locale);
  }
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  let cur: Node | null;
  while ((cur = walker.nextNode())) {
    if (cur.nodeType === Node.TEXT_NODE) {
      syncTextNode(cur as Text, locale);
    } else if (cur.nodeType === Node.ELEMENT_NODE) {
      syncElementAttrs(cur as Element, locale);
    }
  }
}

export function I18nProvider({ children }: { children: React.ReactNode }) {
  const [locale, setLocaleState] = useState<Locale>(() => detectInitialLocale());
  const localeRef = useRef<Locale>(locale);
  const mutatingRef = useRef(false);

  const setLocale = useCallback((next: Locale) => {
    localeRef.current = next;
    setLocaleState(next);
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // ignore
    }
  }, []);

  const toggleLocale = useCallback(() => {
    setLocale(localeRef.current === 'zh' ? 'en' : 'zh');
  }, [setLocale]);

  const t = useCallback(
    (zhText: string, enText?: string) => {
      if (locale === 'zh') return zhText;
      return enText !== undefined ? enText : translateZhToEn(zhText);
    },
    [locale],
  );

  // Sync <html lang> and cross-window storage listener (keeps main & tray popover in sync)
  useEffect(() => {
    localeRef.current = locale;
    document.documentElement.lang = locale === 'en' ? 'en' : 'zh-CN';
  }, [locale]);

  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === STORAGE_KEY && (e.newValue === 'en' || e.newValue === 'zh')) {
        localeRef.current = e.newValue;
        setLocaleState(e.newValue);
      }
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);

  useEffect(() => {
    const rootEl = document.getElementById('root') || document.body;
    if (!rootEl) return;

    const runSync = (target: Node) => {
      if (mutatingRef.current) return;
      mutatingRef.current = true;
      try {
        applyTranslationTree(target, localeRef.current);
      } finally {
        mutatingRef.current = false;
      }
    };

    runSync(rootEl);

    let rafId: number | null = null;
    const observer = new MutationObserver(() => {
      if (mutatingRef.current) return;
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = null;
        runSync(rootEl);
      });
    });

    observer.observe(rootEl, {
      subtree: true,
      childList: true,
      characterData: true,
      attributes: true,
      attributeFilter: [...TRACKED_ATTRS],
    });

    return () => {
      observer.disconnect();
      if (rafId !== null) window.cancelAnimationFrame(rafId);
    };
  }, [locale]);

  return (
    <I18nContext.Provider value={{ locale, setLocale, toggleLocale, t }}>
      {children}
    </I18nContext.Provider>
  );
}
