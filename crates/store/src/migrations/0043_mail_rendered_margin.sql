-- La pagina di base ha ora un margine di default (12px 16px): i documenti già preparati
-- hanno quello vecchio. È solo una cache, si rifà aprendo le mail.
DELETE FROM mail_rendered;
