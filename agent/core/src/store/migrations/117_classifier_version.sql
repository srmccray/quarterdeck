-- Forward: add classifier_version to track which config produced each classification
ALTER TABLE classifications ADD COLUMN classifier_version TEXT;
