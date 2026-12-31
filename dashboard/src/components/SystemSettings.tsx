import { useId, useRef } from "react";
import { Settings, Languages } from "lucide-react";
import { languages, useLocale } from "../locale";

export function SystemSettings() {
  const dialog = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const { t, language, change, temporary } = useLocale();
  return (
    <>
      <button
        type="button"
        className="settings-button"
        aria-haspopup="dialog"
        aria-label={t("System settings")}
        title={t("System settings")}
        onClick={() => dialog.current?.showModal()}
      >
        <Settings size={17} aria-hidden />
        <span>{t("System settings")}</span>
      </button>
      <dialog className="settings" aria-labelledby={titleId} ref={dialog}>
        <h2 id={titleId}>{t("System settings")}</h2>
        <fieldset>
          <legend>
            <Languages aria-hidden size={18} /> {t("Language")}
          </legend>
          {(Object.keys(languages) as (keyof typeof languages)[]).map(
            (code) => (
              <label key={code} lang={code}>
                <input
                  type="radio"
                  name={titleId}
                  value={code}
                  checked={language === code}
                  onChange={() => change(code)}
                />
                {languages[code]}
              </label>
            ),
          )}
        </fieldset>
        <p role="status">
          {temporary
            ? t(
                "Browser storage is unavailable. This choice lasts until you reload.",
              )
            : t("Changes apply immediately and are saved in this browser.")}
        </p>
        <button
          className="primary"
          type="button"
          onClick={() => dialog.current?.close()}
        >
          {t("Done")}
        </button>
      </dialog>
    </>
  );
}
