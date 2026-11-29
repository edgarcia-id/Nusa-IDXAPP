use rust_decimal::Decimal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionSide {
    Buy,
    Sell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionFee {
    Zero,
    Base(Decimal),
    Quote(Decimal),
    Unknown,
    // A confirmed nonzero fee in a currency other than this pair's base or quote.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionFill {
    pub side: PositionSide,
    pub base_quantity: Decimal,
    pub quote_quantity: Decimal,
    pub fee: PositionFee,
    pub quote_quantity_estimated: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PositionInput<'a> {
    // Chronological executions for the selected pair, oldest first.
    pub fills: &'a [PositionFill],
    pub history_complete: bool,
    pub other_pair_activity: bool,
    // Total of the available and held base asset on the exchange.
    pub asset_balance: Decimal,
    pub balance_tolerance: Decimal,
    pub mark_price: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionUnavailable {
    InvalidBalance,
    IncompleteHistory,
    OtherPairActivity,
    InvalidFill,
    InsufficientInventory,
    BalanceMismatch,
    UnsupportedFeeCurrency,
    ArithmeticLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionStatus {
    NoPosition,
    Unavailable(PositionUnavailable),
    Known(PositionMetrics),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionMetrics {
    pub quantity: Decimal,
    pub total_cost: Decimal,
    pub average_cost: Decimal,
    pub mark: Option<PositionMark>,
    pub excludes_unknown_fees: bool,
    pub quote_quantity_estimated: bool,
    // Wallet quantity minus reconstructed quantity. Any admitted difference is
    // outside the reconstructed position, so the mark uses quantity below.
    pub balance_difference: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionMark {
    pub price: Decimal,
    pub market_value: Decimal,
    pub unrealized_quote: Decimal,
    pub unrealized_percent: Decimal,
}

impl PositionMetrics {
    pub fn at_price(&self, mark_price: Option<Decimal>) -> Option<PositionMark> {
        let price = mark_price.filter(|price| *price > Decimal::ZERO)?;
        let market_value = price.checked_mul(self.quantity)?;
        let unrealized_quote = market_value.checked_sub(self.total_cost)?;
        let unrealized_percent = unrealized_quote
            .checked_div(self.total_cost)?
            .checked_mul(Decimal::from(100))?;
        Some(PositionMark {
            price,
            market_value,
            unrealized_quote,
            unrealized_percent,
        })
    }
}

/// Reconstructs a selected pair's open spot position using a moving weighted average.
/// It requires complete coverage of the caller's stated history interval and a wallet
/// balance that reconciles with the reconstructed position.
pub fn calculate_position(input: PositionInput<'_>) -> PositionStatus {
    use PositionUnavailable::*;

    if input.asset_balance < Decimal::ZERO || input.balance_tolerance < Decimal::ZERO {
        return PositionStatus::Unavailable(InvalidBalance);
    }
    if input.asset_balance.is_zero() {
        return PositionStatus::NoPosition;
    }
    if input.other_pair_activity {
        return PositionStatus::Unavailable(OtherPairActivity);
    }
    if !input.history_complete {
        return PositionStatus::Unavailable(IncompleteHistory);
    }

    match reconstruct(input) {
        Ok(metrics) => PositionStatus::Known(metrics),
        Err(reason) => PositionStatus::Unavailable(reason),
    }
}

fn reconstruct(input: PositionInput<'_>) -> Result<PositionMetrics, PositionUnavailable> {
    use PositionUnavailable::*;

    let mut quantity = Decimal::ZERO;
    let mut total_cost = Decimal::ZERO;
    let mut excludes_unknown_fees = false;
    let mut quote_quantity_estimated = false;
    let mut unsupported_purchase_fee = false;

    for fill in input.fills {
        if fill.base_quantity <= Decimal::ZERO || fill.quote_quantity <= Decimal::ZERO {
            return Err(InvalidFill);
        }
        let (base_fee, quote_fee) = match fill.fee {
            PositionFee::Base(amount) => (amount, Decimal::ZERO),
            PositionFee::Quote(amount) => (Decimal::ZERO, amount),
            _ => (Decimal::ZERO, Decimal::ZERO),
        };
        if base_fee < Decimal::ZERO || quote_fee < Decimal::ZERO {
            return Err(InvalidFill);
        }

        excludes_unknown_fees |= fill.fee == PositionFee::Unknown;
        match fill.side {
            PositionSide::Buy => {
                let net = fill
                    .base_quantity
                    .checked_sub(base_fee)
                    .ok_or(ArithmeticLimit)?;
                if net <= Decimal::ZERO {
                    return Err(InvalidFill);
                }
                let paid = fill
                    .quote_quantity
                    .checked_add(quote_fee)
                    .ok_or(ArithmeticLimit)?;
                quantity = quantity.checked_add(net).ok_or(ArithmeticLimit)?;
                total_cost = total_cost.checked_add(paid).ok_or(ArithmeticLimit)?;
                quote_quantity_estimated |= fill.quote_quantity_estimated;
                unsupported_purchase_fee |= fill.fee == PositionFee::Other;
            }
            PositionSide::Sell => {
                // Only a base-denominated selling fee consumes inventory. Quote
                // or other sale fees affect realized proceeds, outside this basis.
                let sold = fill
                    .base_quantity
                    .checked_add(base_fee)
                    .ok_or(ArithmeticLimit)?;
                if sold > quantity {
                    return Err(InsufficientInventory);
                }
                let remaining = quantity.checked_sub(sold).ok_or(ArithmeticLimit)?;
                if remaining.is_zero() {
                    quantity = Decimal::ZERO;
                    total_cost = Decimal::ZERO;
                    excludes_unknown_fees = false;
                    quote_quantity_estimated = false;
                    unsupported_purchase_fee = false;
                } else {
                    let proportion = remaining.checked_div(quantity).ok_or(ArithmeticLimit)?;
                    total_cost = total_cost.checked_mul(proportion).ok_or(ArithmeticLimit)?;
                    if total_cost.is_zero() {
                        return Err(ArithmeticLimit);
                    }
                    quantity = remaining;
                }
            }
        }
    }

    let balance_difference = input
        .asset_balance
        .checked_sub(quantity)
        .ok_or(ArithmeticLimit)?;
    if quantity.is_zero() || balance_difference.abs() > input.balance_tolerance {
        return Err(BalanceMismatch);
    }
    if unsupported_purchase_fee {
        return Err(UnsupportedFeeCurrency);
    }
    let average_cost = total_cost.checked_div(quantity).ok_or(ArithmeticLimit)?;
    if average_cost.is_zero() {
        return Err(ArithmeticLimit);
    }
    let mut metrics = PositionMetrics {
        quantity,
        total_cost,
        average_cost,
        mark: None,
        excludes_unknown_fees,
        quote_quantity_estimated,
        balance_difference,
    };
    metrics.mark = metrics.at_price(input.mark_price);
    Ok(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    fn fill(side: PositionSide, base: &str, quote: &str, fee: PositionFee) -> PositionFill {
        PositionFill {
            side,
            base_quantity: dec(base),
            quote_quantity: dec(quote),
            fee,
            quote_quantity_estimated: false,
        }
    }

    fn input<'a>(fills: &'a [PositionFill], balance: &str) -> PositionInput<'a> {
        PositionInput {
            fills,
            history_complete: true,
            other_pair_activity: false,
            asset_balance: dec(balance),
            balance_tolerance: Decimal::ZERO,
            mark_price: None,
        }
    }

    #[test]
    fn uses_open_weighted_basis_and_known_base_and_quote_fees() {
        use PositionSide::*;
        let fills = [
            fill(Buy, "2", "210", PositionFee::Quote(dec("20"))),
            fill(Buy, "2", "295", PositionFee::Base(dec("0.25"))),
            fill(Sell, "1.25", "225", PositionFee::Base(dec("0.25"))),
            fill(Sell, "0.25", "55", PositionFee::Quote(dec("5"))),
        ];
        let position = calculate_position(PositionInput {
            mark_price: Some(dec("160")),
            ..input(&fills, "2")
        });
        let PositionStatus::Known(metrics) = position else {
            panic!("Unexpected position: {position:?}");
        };
        assert_eq!(metrics.quantity, dec("2"));
        assert_eq!(metrics.total_cost, dec("280"));
        assert_eq!(metrics.average_cost, dec("140"));
        assert!(!metrics.excludes_unknown_fees);
        let mark = metrics.mark.unwrap();
        assert_eq!(mark.market_value, dec("320"));
        assert_eq!(mark.unrealized_quote, dec("40"));
        assert_eq!(mark.unrealized_percent.round_dp(8), dec("14.28571429"));
        let lower_mark = metrics.at_price(Some(dec("130"))).unwrap();
        assert_eq!(lower_mark.unrealized_quote, dec("-20"));
        assert_eq!(
            lower_mark.unrealized_percent.round_dp(8),
            dec("-7.14285714")
        );
    }

    #[test]
    fn distinguishes_incomplete_other_pair_and_unmatched_inventory() {
        use PositionSide::*;
        use PositionStatus::Unavailable;
        use PositionUnavailable::*;
        let fills = [fill(Buy, "1", "200", PositionFee::Zero)];
        assert_eq!(
            calculate_position(input(&fills, "2")),
            Unavailable(BalanceMismatch)
        );
        assert_eq!(
            calculate_position(input(&[], "0.001")),
            Unavailable(BalanceMismatch)
        );
        assert_eq!(
            calculate_position(PositionInput {
                history_complete: false,
                ..input(&fills, "1")
            }),
            Unavailable(IncompleteHistory)
        );
        assert_eq!(
            calculate_position(PositionInput {
                other_pair_activity: true,
                ..input(&fills, "1")
            }),
            Unavailable(OtherPairActivity)
        );
        let sells = [fill(Sell, "1", "100", PositionFee::Zero), fills[0]];
        assert_eq!(
            calculate_position(input(&sells, "1")),
            Unavailable(InsufficientInventory)
        );
        assert_eq!(
            calculate_position(PositionInput {
                history_complete: false,
                ..input(&fills, "0")
            }),
            PositionStatus::NoPosition
        );
    }

    #[test]
    fn resets_unsupported_and_unknown_fees_after_a_full_exit() {
        use PositionSide::*;
        let fills = [
            fill(Buy, "1", "100", PositionFee::Other),
            fill(Sell, "1", "120", PositionFee::Unknown),
            fill(Buy, "2", "400", PositionFee::Zero),
            fill(Sell, "1", "250", PositionFee::Other),
        ];
        assert_eq!(
            calculate_position(input(&fills[..1], "1")),
            PositionStatus::Unavailable(PositionUnavailable::UnsupportedFeeCurrency)
        );
        let position = calculate_position(input(&fills, "1"));
        let PositionStatus::Known(metrics) = position else {
            panic!("Unexpected position: {position:?}");
        };
        assert_eq!(metrics.average_cost, dec("200"));
        assert!(!metrics.excludes_unknown_fees);
        assert!(metrics.mark.is_none());
        assert!(metrics.at_price(None).is_none());
        assert!(metrics.at_price(Some(Decimal::ZERO)).is_none());
    }

    #[test]
    fn labels_estimated_purchase_and_any_admitted_wallet_dust() {
        use PositionSide::*;
        let fills = [PositionFill {
            quote_quantity_estimated: true,
            ..fill(Buy, "1", "10", PositionFee::Unknown)
        }];
        let position = calculate_position(PositionInput {
            balance_tolerance: dec("0.00000001"),
            mark_price: Some(dec("11")),
            ..input(&fills, "1.00000001")
        });
        let PositionStatus::Known(metrics) = position else {
            panic!("Unexpected position: {position:?}");
        };
        assert!(metrics.excludes_unknown_fees);
        assert!(metrics.quote_quantity_estimated);
        assert_eq!(metrics.balance_difference, dec("0.00000001"));
        assert_eq!(metrics.mark.unwrap().market_value, dec("11"));
        assert_eq!(
            calculate_position(input(&fills, "1.00000001")),
            PositionStatus::Unavailable(PositionUnavailable::BalanceMismatch)
        );
    }

    #[test]
    fn invalid_execution_or_overflow_cannot_create_a_position() {
        use PositionSide::*;
        use PositionStatus::Unavailable;
        use PositionUnavailable::*;
        let invalid = [fill(Buy, "1", "80", PositionFee::Base(dec("1")))];
        assert_eq!(
            calculate_position(input(&invalid, "1")),
            Unavailable(InvalidFill)
        );
        let negative = [fill(Buy, "1", "80", PositionFee::Quote(dec("-0.1")))];
        assert_eq!(
            calculate_position(input(&negative, "1")),
            Unavailable(InvalidFill)
        );
        let high_cost = PositionFill {
            quote_quantity: Decimal::MAX,
            ..fill(Buy, "1", "80", PositionFee::Zero)
        };
        assert_eq!(
            calculate_position(input(&[high_cost, high_cost], "2")),
            Unavailable(ArithmeticLimit)
        );
    }
}
