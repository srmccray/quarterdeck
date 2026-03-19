-- Migration 110: Backfill system turns
--
-- Turns whose raw prompt starts with a recognised system-generated XML tag
-- are reclassified as status = 'system' with duration_ms = 0.
-- This corrects historical captures made before system prompt detection was
-- added (migration 110 / turn_detector.rs is_system_prompt).
--
-- The join is only possible when raw_prompts rows exist for the turn.
-- Turns without a raw_prompts row are unaffected.

UPDATE turns SET status = 'system', duration_ms = 0
WHERE id IN (
    SELECT t.id
    FROM turns t
    JOIN raw_prompts rp ON rp.turn_id = t.id
    WHERE rp.prompt_text LIKE '<task-notification>%'
       OR rp.prompt_text LIKE '<system-reminder>%'
       OR rp.prompt_text LIKE '<command-message>%'
);
