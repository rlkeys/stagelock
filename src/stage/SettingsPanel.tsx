import { useI18n } from "../i18n/I18nProvider.tsx";
import { isLocale, LOCALES } from "../i18n/translate.ts";
import { Button, Select, Slider } from "../ui.tsx";
import { MAX_BRIGHTNESS, MIN_BRIGHTNESS } from "./brightness.ts";
import { Line, Popover } from "./Popover.tsx";
import { HOLD_SOUNDS, MOMENTS, type Rescue } from "./rescue.ts";

/** How this operator likes the app. Nothing here belongs to the show. */
export function SettingsPanel({
  rescue,
  brightness,
  onBrightness,
  onPedal,
  onMeasurements,
  onClose,
}: {
  rescue: Rescue;
  brightness: number;
  onBrightness: (percent: number) => void;
  onPedal: () => void;
  onMeasurements: () => void;
  onClose: () => void;
}) {
  const { t, locale, setLocale } = useI18n();
  return (
    <Popover
      label={t("menu.title")}
      className="fixed top-10 right-3 w-92 gap-3 px-4.5 py-3.5"
      onClose={onClose}
    >
      <div className="flex flex-col gap-1.5">
        <Line label={t("menu.moment")}>
          <Select
            aria-label={t("menu.moment")}
            value={rescue.moment}
            onChange={({ target }) => {
              const chosen = MOMENTS.find((moment) => moment === target.value);
              if (chosen) {
                rescue.setMoment(chosen);
              }
            }}
          >
            {MOMENTS.map((moment) => (
              <option key={moment} value={moment}>
                {t(`rescue.timing.${moment}`)}
              </option>
            ))}
          </Select>
        </Line>
        <p className="text-soft text-xs">{t(`rescue.hint.${rescue.moment}`)}</p>
      </div>
      <div className="flex flex-col gap-1.5">
        <Line label={t("menu.hold")}>
          <Select
            aria-label={t("menu.hold")}
            value={rescue.holdSound}
            onChange={({ target }) => {
              const chosen = HOLD_SOUNDS.find((sound) => sound === target.value);
              if (chosen) {
                rescue.setHoldSound(chosen);
              }
            }}
          >
            {HOLD_SOUNDS.map((sound) => (
              <option key={sound} value={sound}>
                {t(`hold.${sound}`)}
              </option>
            ))}
          </Select>
        </Line>
        {rescue.holdSound !== "sound" && (
          <p className="text-soft text-xs">{t("hold.silenceHint")}</p>
        )}
      </div>
      <Line label={t("pedal.title")}>
        <Button onClick={onPedal}>{t("pedal.open")}</Button>
      </Line>
      <Line label={t("menu.brightness")}>
        <Slider
          className="w-28"
          aria-label={t("menu.brightness")}
          min={MIN_BRIGHTNESS}
          max={MAX_BRIGHTNESS}
          step={5}
          value={brightness}
          onChange={({ target }) => onBrightness(target.valueAsNumber)}
        />
        <span className="w-10 text-right">{brightness}%</span>
      </Line>
      <Line label={t("language")}>
        <Select
          aria-label={t("language")}
          value={locale}
          onChange={({ target }) => isLocale(target.value) && setLocale(target.value)}
        >
          {Object.entries(LOCALES).map(([code, name]) => (
            <option key={code} value={code} lang={code}>
              {name}
            </option>
          ))}
        </Select>
      </Line>
      <Line label={t("meters.title")}>
        <Button onClick={onMeasurements}>{t("menu.show")}</Button>
      </Line>
    </Popover>
  );
}
