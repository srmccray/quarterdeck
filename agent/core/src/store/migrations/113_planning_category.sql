-- Forward
INSERT INTO classification_categories (id, label, description)
VALUES ('planning', 'Planning', 'Creating, updating, or triaging issues, tasks, and project management artifacts')
ON CONFLICT(id) DO NOTHING;
