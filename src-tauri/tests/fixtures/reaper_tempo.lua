-- Grava em reaper_tempo.txt o instante de cada pulso segundo o REAPER, para o teste
-- `gradual_changes_match_reaper` (src/audio/click/tempo.rs).
--
-- Uso: abra um projeto novo e vazio, Actions > Show action list > New action > Load ReaScript,
-- escolha este arquivo e execute-o. O projeto pode ser descartado depois.

if reaper.CountMediaItems(0) > 0 or reaper.CountTempoTimeSigMarkers(0) > 0 then
  reaper.MB("Abra um projeto novo e vazio antes de executar.", "StageLock", 0)
  return
end

-- compasso, pulso, BPM, numerador, denominador, gradual
-- Fora do primeiro pulso, a fórmula fica zerada (mantém a anterior): com ela, o REAPER move a mudança
-- para o compasso seguinte.
local changes = {
  { 0, 0, 100, 4, 4, false },
  { 2, 0, 100, 4, 4, true },
  { 10, 0, 140, 4, 4, false },
  { 12, 2, 140, 0, 0, true },
  { 14, 0, 60, 4, 4, false },
  { 15, 0, 90, 6, 8, true },
  { 19, 0, 150, 6, 8, false },
}
for _, c in ipairs(changes) do
  reaper.SetTempoTimeSigMarker(0, -1, -1, c[1], c[2], c[3], c[4], c[5], c[6])
end
reaper.UpdateTimeline()

local folder = debug.getinfo(1, "S").source:match("^@(.*[\\/])")
local file = assert(io.open(folder .. "reaper_tempo.txt", "w"))
for bar = 0, 20 do
  local beats = bar < 15 and 4 or 6
  for beat = 0, beats - 1 do
    local time = reaper.TimeMap2_beatsToTime(0, beat, bar)
    file:write(string.format("%d %d %.9f\n", bar, beat, time))
  end
end
file:close()
