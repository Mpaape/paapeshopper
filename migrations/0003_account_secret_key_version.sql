-- Key version for account secrets; the master key itself lives outside the
-- database in a Kubernetes Secret and is never written to SQLite.
ALTER TABLE account_secrets ADD COLUMN key_version TEXT NOT NULL DEFAULT '1';
