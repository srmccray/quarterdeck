-- Migration 108: Add status column to sessions table
--
-- Valid values: 'active', 'completed', 'abandoned'
-- Backfill: sessions with ended_at are 'completed'; others remain 'active'.

ALTER TABLE sessions ADD COLUMN status TEXT NOT NULL DEFAULT 'active';

UPDATE sessions SET status = 'completed' WHERE ended_at IS NOT NULL;
