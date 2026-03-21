-- Fix sessions with 0 turns that were incorrectly marked 'completed' by
-- migration 108. Zero-turn sessions should be 'abandoned'.
UPDATE sessions
SET status = 'abandoned'
WHERE status = 'completed'
  AND (SELECT COUNT(*) FROM turns WHERE turns.session_id = sessions.id) = 0;
