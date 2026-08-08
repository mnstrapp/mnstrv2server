-- Add down migration script here
ALTER TABLE battles
DROP COLUMN accepted,
DROP COLUMN rejected;
