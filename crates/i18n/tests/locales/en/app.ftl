-brand = Myos
home-title = Welcome to { -brand }
sets-done = { $count ->
    [one] { $count } set done
   *[other] { $count } sets done
}
lifted = You lifted { $weight } today
progress = { NUMBER($ratio, style: "percent") } of the goal
only-english = Only in English
