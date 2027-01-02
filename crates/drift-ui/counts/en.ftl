selected-downloads = { $count ->
    [one] { $formatted } download selected
   *[other] { $formatted } downloads selected
    }
copied-links = { $count ->
    [one] { $formatted } link copied to clipboard
   *[other] { $formatted } links copied to clipboard
    }
