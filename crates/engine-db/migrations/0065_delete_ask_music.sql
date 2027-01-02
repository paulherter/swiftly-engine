-- Music can be asked to be deleted, too: whose album or song it is.
ALTER TABLE delete_ask ADD COLUMN artist TEXT;
