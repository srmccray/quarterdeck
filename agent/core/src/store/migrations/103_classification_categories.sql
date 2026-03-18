-- Forward
CREATE TABLE classification_categories (
    id          TEXT PRIMARY KEY,   -- slug: 'context_loading', 'generation', etc.
    label       TEXT NOT NULL,      -- display label: 'Context Loading'
    description TEXT NOT NULL,
    active      INTEGER NOT NULL DEFAULT 1  -- boolean: 1=active, 0=retired
);

-- Seed the taxonomy (inserted in migration, not application code)
INSERT INTO classification_categories (id, label, description) VALUES
    ('context_loading', 'Context Loading',  'Loading files, reading docs, exploring codebase structure'),
    ('generation',      'Generation',       'Writing new code, generating boilerplate, scaffolding'),
    ('iteration',       'Iteration',        'Editing and refining existing code based on feedback'),
    ('debugging',       'Debugging',        'Diagnosing and fixing errors, reading stack traces'),
    ('exploration',     'Exploration',      'Researching APIs, reading docs, trying things to understand'),
    ('documentation',   'Documentation',    'Writing or updating docs, comments, READMEs'),
    ('testing',         'Testing',          'Running tests, writing test cases, validating behavior'),
    ('code_review',     'Code Review',      'Reviewing diffs, understanding changes, suggesting improvements'),
    ('unclassified',    'Unclassified',     'Below confidence threshold or ambiguous signal');
