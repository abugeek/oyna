@{
    # Include default rules
    IncludeDefaultRules = $true

    # Exclude PSAvoidUsingWriteHost because these are interactive operator scripts
    ExcludeRules = @(
        'PSAvoidUsingWriteHost'
    )
}
