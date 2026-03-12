---
paths:
  - "server/**"
  - "features/**"
---

# BDD First

## Rule

Every API endpoint and every domain behavior with external effects MUST have a Cucumber feature file written BEFORE the implementation code. This is not optional -- it is a core product philosophy decision.

## Why

1. Living documentation that stays accurate because it's executable
2. Regression harness that catches behavior changes
3. SOC2 processing integrity evidence (audit trail of expected vs actual behavior)

## Do This

1. Write the `.feature` file in `features/<domain>/`
2. Write step definitions
3. Run the feature (it should fail -- red)
4. Implement the code
5. Run the feature (it should pass -- green)

## Don't Do This

- Writing implementation code before the feature file exists
- Writing feature files that describe implementation details instead of behavior
- Using technical jargon in Given/When/Then steps (write for a domain expert reader)

## Feature File Style

```gherkin
Feature: Session classification confidence
  Sessions below the confidence threshold are labeled unclassified
  rather than shown with a bad guess.

  Scenario: Low confidence classification defaults to unclassified
    Given a session with ambiguous activity signals
    When the classifier runs
    Then the classification label is "unclassified"
    And the confidence score is below 0.6
```
