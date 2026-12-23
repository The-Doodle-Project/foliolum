-- #93: an account without a name had its email stored as its name, which other members could see.
update users set name = '' where name like '%@%'
