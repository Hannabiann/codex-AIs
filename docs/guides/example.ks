var total = 2 + 3 * 4;
function label(value) {
    if (value > 10) return "больше десяти";
    return "не больше десяти";
}
{/<p>Результат: <b> %total </b> — <em> %label(total) </em></p>/}
