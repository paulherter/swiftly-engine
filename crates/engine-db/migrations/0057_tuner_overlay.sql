-- 0057 (Live TV): addresses of an overlay network (100.64/10, Tailscale) count as the own network from here on.
-- A tuner that is already there keeps its channels at such addresses; a new one follows the rule.
ALTER TABLE live_tuner ADD COLUMN allow_overlay INT NOT NULL DEFAULT 0;
UPDATE live_tuner SET allow_overlay = 1 WHERE source NOT LIKE 'preset:%';
