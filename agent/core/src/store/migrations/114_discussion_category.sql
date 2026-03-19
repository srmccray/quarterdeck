-- Forward
INSERT INTO classification_categories (id, label, description)
VALUES ('discussion', 'Discussion', 'Pure conversation turns with no tool invocations')
ON CONFLICT(id) DO NOTHING;
