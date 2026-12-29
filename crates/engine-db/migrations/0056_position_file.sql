-- 0056 (versions of different length): the file a saved place was reached in, set only when that version is
-- longer or shorter than the title says. Minute 100 of a long cut lies behind the end of the normal version.
-- No reference on purpose: the watched state outlives the files.
ALTER TABLE user_item_data ADD COLUMN position_file BLOB;
