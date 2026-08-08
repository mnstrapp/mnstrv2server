-- Add up migration script here
ALTER TABLE battles
ADD COLUMN accepted BOOLEAN,
ADD COLUMN rejected BOOLEAN;
