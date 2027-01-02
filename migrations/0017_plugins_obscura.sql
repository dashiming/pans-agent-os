-- Register the built-in `obscura` headless-browser plugin.
INSERT INTO pans_plugins (id) VALUES ('obscura')
ON CONFLICT (id) DO NOTHING;