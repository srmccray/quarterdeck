-- Migration 109: Add status column to turns table
--
-- Valid values: 'active', 'completed', 'interrupted'
-- Backfill: turns with ended_at and event_count > 0 are 'completed'.
-- Backfill: turns with ended_at and event_count = 0 are 'interrupted'.
-- Turns without ended_at remain 'active'.

ALTER TABLE turns ADD COLUMN status TEXT NOT NULL DEFAULT 'active';

UPDATE turns SET status = 'completed'   WHERE ended_at IS NOT NULL AND event_count > 0;
UPDATE turns SET status = 'interrupted' WHERE ended_at IS NOT NULL AND event_count = 0;
