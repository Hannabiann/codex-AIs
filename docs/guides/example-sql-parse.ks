var sql = "SELECT OBJECT, \"Registered\" FROM \"Docs\" WHERE \"Case\" = 123456 AND \"Registered\" >= {d '2026-01-01'} ORDER BY \"Registered\" ASC";
var connection = DriverManager.getConnection();
var statement = connection.prepareStatement(sql);
{/SQL parsed/}
