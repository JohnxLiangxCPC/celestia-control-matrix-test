import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { diagnostics, labels, zhTW, type Message } from "./messages";

const preference = "celestia.language";
export const languages = { "zh-TW": "繁體中文", en: "English" };
type Language = keyof typeof languages;

function initialLanguage(): Language {
  try {
    const saved = localStorage.getItem(preference);
    if (saved === "zh-TW" || saved === "en") return saved;
  } catch {
    // A locked-down browser can still switch languages for this page.
  }
  return /^zh(-|$)/i.test(navigator.language) ? "zh-TW" : "en";
}

function translations(language: Language) {
  const chinese = language === "zh-TW";
  const formatter = new Intl.DateTimeFormat(language, {
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
    second: "2-digit",
  });
  return {
    language,
    t(key: Message, values?: Record<string, string | number>) {
      const text = chinese ? zhTW[key] : key;
      return values
        ? text.replace(/\{(\w+)\}/g, (_, name) => String(values[name]))
        : text;
    },
    label(value: string) {
      return chinese && Object.hasOwn(labels, value) ? labels[value] : value;
    },
    diagnostic(code: string) {
      return chinese && Object.hasOwn(diagnostics, code)
        ? diagnostics[code] + " (" + code + ")"
        : code;
    },
    date(value: string) {
      const time = Date.parse(value);
      return Number.isFinite(time) ? formatter.format(time) : value;
    },
  };
}

const Locale = createContext<
  | (ReturnType<typeof translations> & {
      change: (language: Language) => void;
      temporary: boolean;
    })
  | null
>(null);

export function LanguageProvider({ children }: { children: ReactNode }) {
  const [language, setLanguage] = useState(initialLanguage);
  const [temporary, setTemporary] = useState(false);
  const copy = useMemo(() => translations(language), [language]);
  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);
  function change(next: Language) {
    setLanguage(next);
    try {
      localStorage.setItem(preference, next);
      setTemporary(false);
    } catch {
      setTemporary(true);
    }
  }
  return (
    <Locale.Provider value={{ ...copy, change, temporary }}>
      {children}
    </Locale.Provider>
  );
}

export function useLocale() {
  const locale = useContext(Locale);
  if (!locale) throw new Error("Missing LanguageProvider");
  return locale;
}
