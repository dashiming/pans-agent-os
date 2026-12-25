-- Unify Herdr naming: legacy 'still' approval kind -> 'herdr'
UPDATE pans_approval_requests SET kind = 'herdr' WHERE kind = 'still';